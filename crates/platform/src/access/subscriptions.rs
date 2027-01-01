// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Ordering;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::identity::crypto::random_bytes;
use madops_base::json::js_cmp;
use madops_base::record::{db_of, forbidden, invalid, not_found};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{APP, DEVELOPER_APP, KEY, strings, subscription_schema, unique};
use super::webhooks::{API_VERSION, DELIVERY, RESUMED, SIGNING_SECRET, SUBSCRIPTION, WEBHOOK_EVENTS, subscriber_reader, webhook_module};
use crate::store::{FindOptions, NewObject, PlatformObject, create, find, find_here, list, save, save_as};
use crate::util::{EXAMPLE_ID, defaults, derived_id, hash, id, instant, is_https, platform_tool, require_user, role_here};
use madops_base::json::str_of as text_of;

fn subscription_out(s: &PlatformObject) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), Value::String(s.id.clone()));
    for key in ["appId", "events", "url", "version", "status"] {
        if let Some(value) = s.get(key) {
            out.insert(key.to_owned(), value.clone());
        }
    }
    Value::Object(out)
}

enum Holds {
    Scopes(Vec<String>),
    All,
    Rights(Option<Value>),
}

impl Holds {
    fn allows(&self, module: &str, action: &str) -> bool {
        match self {
            Self::Scopes(scopes) => scopes.contains(&format!("{module}.{action}")),
            Self::All => true,
            Self::Rights(rights) => rights
                .as_ref()
                .and_then(|r| r.get(module))
                .and_then(Value::as_array)
                .is_some_and(|actions| actions.iter().any(|a| a.as_str() == Some(action))),
        }
    }
}

async fn scopes_of_caller(ctx: &Ctx, id: &str) -> Result<Holds, Error> {
    let db = db_of(ctx)?;
    if let Some(app) = find(db, APP, id, FindOptions::default()).await? {
        return Ok(Holds::Scopes(strings(app.get("scopes")).unwrap_or_default()));
    }
    let key = find(db, KEY, id, FindOptions::default()).await?;
    if key.as_ref().and_then(|k| k.text("kind")) == Some("master") {
        return Ok(Holds::All);
    }
    Ok(Holds::Rights(key.and_then(|k| k.get("rights").filter(|r| r.is_object()).cloned())))
}

async fn cap_of(ctx: &Ctx, id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let caller = match find(db, APP, id, FindOptions::default()).await? {
        Some(app) => Some(app),
        None => find(db, KEY, id, FindOptions::default()).await?,
    };
    if let Some(caller) = caller {
        let or_null = |key: &str| caller.get(key).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
        return Ok(json!({ "roleId": or_null("cappedByRoleId"), "builtIn": or_null("cappedByBuiltIn") }));
    }
    let role = role_here(ctx).await?;
    let built_in = role.as_ref().and_then(|r| r.built_in);
    let role_id = if built_in.is_some() { Value::Null } else { role.as_ref().and_then(|r| r.id.clone()).map_or(Value::Null, Value::String) };
    Ok(json!({ "roleId": role_id, "builtIn": built_in.map_or(Value::Null, |b| Value::String(b.as_str().to_owned())) }))
}

async fn registered_address(ctx: &Ctx, app_id: &str) -> Result<Option<String>, Error> {
    let db = db_of(ctx)?;
    let app = find(db, APP, app_id, FindOptions::default()).await?;
    let Some(developer_app_id) = app.as_ref().and_then(|a| a.text("developerAppId")) else { return Ok(None) };
    Ok(find(db, DEVELOPER_APP, developer_app_id, FindOptions::default()).await?.and_then(|d| d.text("webhookUrl").map(str::to_owned)))
}

fn calling_app(ctx: &Ctx) -> Result<String, Error> {
    let principal = &ctx.tenant.principal;
    match principal.kind {
        PrincipalKind::App => Ok(principal.id.clone()),
        PrincipalKind::ConnectedAssistant => Ok(derived_id(&["grant-app", &ctx.tenant.account_id, &principal.id])),
        _ => {
            let user = require_user(&ctx.tenant)?;
            Ok(derived_id(&["user-app", &ctx.tenant.account_id, &user]))
        }
    }
}

fn owns_subscription(ctx: &Ctx, data: &Value) -> bool {
    let principal = &ctx.tenant.principal;
    match principal.kind {
        PrincipalKind::App => data.get("appId").and_then(Value::as_str) == Some(principal.id.as_str()),
        PrincipalKind::ConnectedAssistant => data.get("grantId").and_then(Value::as_str) == Some(principal.id.as_str()),
        _ => true,
    }
}

async fn subscribe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let events = strings(input.get("events")).unwrap_or_default();
    for (n, event) in events.iter().enumerate() {
        if webhook_module(event).is_none() {
            let names: Vec<&str> = WEBHOOK_EVENTS.iter().map(|(name, _)| *name).collect();
            return Err(invalid(format!("events.{n}"), format!("\"{event}\" is not an event. The events are: {}.", names.join(", "))).into());
        }
    }
    let app_id = calling_app(&ctx)?;
    let registered = if input.get("url").is_none() { registered_address(&ctx, &app_id).await? } else { None };
    let Some(url) = text_of(&input, "url").or(registered.as_deref()) else {
        return Err(invalid("url", "Name the https address the events go to.").into());
    };
    if !is_https(url) {
        return Err(invalid("url", format!("{url} is not an https address.")).into());
    }
    let principal = ctx.tenant.principal.clone();
    if principal.kind == PrincipalKind::App {
        let holds = scopes_of_caller(&ctx, &app_id).await?;
        for event in &events {
            let module = webhook_module(event).unwrap_or_default();
            if !holds.allows(&module, "view") {
                return Err(forbidden(format!("The App needs the scope {module}.view for {event}."), None).into());
            }
        }
    }
    let mut own = Map::new();
    if principal.kind != PrincipalKind::App {
        own.insert("subscribedBy".into(), json!(require_user(&ctx.tenant)?));
        if principal.kind == PrincipalKind::ConnectedAssistant {
            own.insert("grantId".into(), json!(principal.id));
        }
    }
    if principal.kind == PrincipalKind::ConnectedAssistant {
        let mut reader = Map::new();
        reader.insert("appId".into(), json!(app_id));
        for (key, value) in &own {
            reader.insert(key.clone(), value.clone());
        }
        let reader = Value::Object(reader);
        for event in &events {
            let module = webhook_module(event).unwrap_or_default();
            if subscriber_reader(&ctx, &reader, &module).await?.is_none() {
                return Err(forbidden(format!("This assistant may not read {module}, so it cannot subscribe to {event}."), None).into());
            }
        }
    }
    let signing_secret = format!("whsec_{}", STANDARD.encode(random_bytes(32)));
    let signing_secret_id = secrets::put(db_of(&ctx)?, PutSecret { purpose: SIGNING_SECRET.to_owned(), value: signing_secret.clone(), sub_account_id: None }).await?;
    let mut data = Map::new();
    data.insert("appId".into(), json!(app_id));
    data.insert("events".into(), json!(unique(events)));
    data.insert("url".into(), json!(url));
    data.insert("version".into(), input.get("version").cloned().unwrap_or_else(|| json!(API_VERSION)));
    data.insert("status".into(), json!("active"));
    data.insert("signingSecretHash".into(), json!(hash(&signing_secret)));
    data.insert("signingSecretId".into(), json!(signing_secret_id));
    data.insert("cap".into(), cap_of(&ctx, &app_id).await?);
    for (key, value) in own {
        data.insert(key, value);
    }
    let made = create(&ctx, NewObject::new(SUBSCRIPTION, Value::Object(data))).await?;
    Ok(json!({ "id": made.id, "subscription": subscription_out(&made), "signingSecret": signing_secret }))
}

async fn unsubscribe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let s = find_here(&ctx, SUBSCRIPTION, text_of(&input, "id").unwrap_or_default(), true, false).await?;
    let Some(s) = s.filter(|s| owns_subscription(&ctx, &s.data)) else { return Err(not_found().into()) };
    let saved = save_as(&ctx, &s, s.data.clone(), Some(true)).await?;
    Ok(subscription_out(&saved))
}

pub async fn end_subscriptions(ctx: &Ctx, app_id: &str) -> Result<(), Error> {
    for s in list(db_of(ctx)?, SUBSCRIPTION, "o.data->>'appId' = $2", &[Param::from(app_id)]).await? {
        save_as(ctx, &s, s.data.clone(), Some(true)).await?;
    }
    Ok(())
}

async fn resume(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let s = find_here(&ctx, SUBSCRIPTION, text_of(&input, "id").unwrap_or_default(), true, false).await?;
    let Some(s) = s.filter(|s| owns_subscription(&ctx, &s.data)) else { return Err(not_found().into()) };
    if s.text("status") != Some("failing") {
        return Ok(kept(&ctx, subscription_out(&s)));
    }
    let mut data = s.data_map();
    data.insert("status".into(), json!("active"));
    let saved = save(&ctx, &s, Value::Object(data)).await?;
    ctx.activity.event(BusinessEventInput::new(RESUMED, Map::from_iter([("subscriptionId".to_owned(), json!(s.id))])));
    Ok(subscription_out(&saved))
}

async fn subscription_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let here = ctx.tenant.sub_account_id.clone();
    let app_id = input.get("appId");
    let found: Vec<Value> = list(db_of(&ctx)?, SUBSCRIPTION, "true", &[])
        .await?
        .iter()
        .filter(|s| s.sub_account_id == here && owns_subscription(&ctx, &s.data) && (app_id.is_none() || s.get("appId") == app_id))
        .map(subscription_out)
        .collect();
    Ok(json!({ "subscriptions": found }))
}

fn slice_index(at: f64, len: usize) -> usize {
    let len_f = len as f64;
    let at = if at.is_nan() { 0.0 } else { at.trunc() };
    let index = if at < 0.0 { (len_f + at).max(0.0) } else { at.min(len_f) };
    index as usize
}

async fn deliveries_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let s = find(db, SUBSCRIPTION, text_of(&input, "subscriptionId").unwrap_or_default(), FindOptions { deleted: true, ..FindOptions::default() }).await?;
    let principal = &ctx.tenant.principal;
    let Some(s) = s.filter(|s| principal.kind != PrincipalKind::App || s.text("appId") == Some(principal.id.as_str())) else {
        return Err(not_found().into());
    };
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0);
    let cursor = match input.get("cursor") {
        Some(Value::String(text)) => z::string_to_number(text),
        _ => 0.0,
    };
    let offset = if cursor.is_nan() || cursor == 0.0 { 0.0 } else { cursor };
    let found = list(db, DELIVERY, "o.data->>'subscriptionId' = $2 AND o.data->>'result' IS NOT NULL", &[Param::from(s.id.as_str())]).await?;
    let mut all: Vec<Value> = found
        .iter()
        .map(|d| {
            let or_null = |key: &str| d.get(key).cloned().unwrap_or(Value::Null);
            json!({
                "id": d.id,
                "subscriptionId": or_null("subscriptionId"),
                "eventId": or_null("eventId"),
                "event": or_null("event"),
                "attempt": or_null("attempt"),
                "at": d.get("at").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(d.created_at)),
                "result": d.get("result").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!("failed")),
                "status": or_null("status"),
            })
        })
        .collect();
    all.sort_by(|a, b| {
        let at = |v: &Value| v.get("at").map(z::value_string).unwrap_or_default();
        match js_cmp(&at(a), &at(b)) {
            Ordering::Less => Ordering::Greater,
            Ordering::Greater => Ordering::Less,
            Ordering::Equal => {
                let attempt = |v: &Value| v.get("attempt").and_then(Value::as_f64).unwrap_or(f64::NAN);
                let diff = attempt(b) - attempt(a);
                if diff > 0.0 {
                    Ordering::Greater
                } else if diff < 0.0 {
                    Ordering::Less
                } else {
                    Ordering::Equal
                }
            }
        }
    });
    let end = offset + limit;
    let (from, to) = (slice_index(offset, all.len()), slice_index(end, all.len()));
    let page: Vec<Value> = if from < to { all[from..to].to_vec() } else { Vec::new() };
    let cursor = if (all.len() as f64) > end { json!(z::number_string(end)) } else { Value::Null };
    Ok(json!({ "deliveries": page, "cursor": cursor }))
}

fn subscription_tool(tool: Tool) -> Tool {
    platform_tool(Tool {
        scope: ToolScope::SubAccount,
        app_own: true,
        ..tool
    })
}

fn delivery_schema() -> z::Schema {
    z::object([
        ("id", id()),
        ("subscriptionId", id()),
        ("eventId", id()),
        ("event", z::string()),
        ("attempt", z::number().int().min(1.0)),
        ("at", instant()),
        ("result", z::enumeration(&["delivered", "failed", "timed-out"])),
        ("status", z::number().int().nullable()),
    ])
}

pub fn tools() -> Vec<Tool> {
    let people_and_apps = vec![PrincipalKind::App, PrincipalKind::User, PrincipalKind::ConnectedAssistant];
    vec![
        subscription_tool(Tool {
            name: "webhooks.subscriptions.create",
            title: "Subscribe to webhook events",
            description: "Called by an App: subscribes an https address to versioned events here, each needing the App's view scope in the module named: contact.created, contact.updated and contact.deleted (contacts); opportunity.created and opportunity.stage.changed (opportunities); task.created and task.completed (tasks); message.received and message.sent (conversations); appointment.booked, appointment.cancelled, appointment.rescheduled and appointment.status-changed (calendars); invoice.paid and payment.received (payments); form.submitted (sites). message.received carries the message (its conversation, Contact, Channel, subject, text, how many files and when it came), invoice.paid and payment.received their amounts as { amountMicros, currency }, form.submitted the form and its answers. An App of this Account that names no address uses the webhook address it was registered with. Deliveries are signed as the Standard Webhooks scheme says, with the signing secret, answered once; every attempt at one event carries the same event id.",
            input: z::object([("events", z::array(z::string()).min(1)), ("url", z::string().optional()), ("version", z::string().optional())]),
            output: z::object([("id", id()), ("subscription", subscription_schema()), ("signingSecret", z::string().min(16))]),
            shown_once: vec!["signingSecret"],
            tables: vec!["platform_objects"],
            action_class: ActionClass::Compensatable,
            principals: people_and_apps.clone(),
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            examples: vec![json!({ "events": ["contact.created"], "url": "https://hooks.example/contacts" })],
            handler: handler(subscribe),
            ..defaults()
        }),
        subscription_tool(Tool {
            name: "webhooks.subscriptions.delete",
            title: "Delete a webhook subscription",
            description: "Deletes a webhook subscription; nothing more is delivered to its address.",
            input: z::object([("id", id())]),
            output: subscription_schema(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Compensatable,
            takes_away: TakesAway::Yes,
            principals: people_and_apps.clone(),
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(unsubscribe),
            ..defaults()
        }),
        subscription_tool(Tool {
            name: "webhooks.subscriptions.resume",
            title: "Turn a webhook on again",
            description: "Turns a failing webhook subscription on again, with the same address and signing secret, and sends what it missed in the last 24 hours, oldest first, each event once.",
            input: z::object([("id", id())]),
            output: subscription_schema(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Compensatable,
            principals: people_and_apps.clone(),
            permission: Permission { module: "apps", action: RoleAction::ManageSettings },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(resume),
            ..defaults()
        }),
        subscription_tool(Tool {
            name: "webhooks.subscriptions.list",
            title: "List webhook subscriptions",
            description: "The webhook subscriptions here, oldest first, optionally one App's: the events each sends, its address, version and whether it is failing. An App lists only its own. Signing secrets are never shown again.",
            input: z::object([("appId", id().optional())]),
            output: z::object([("subscriptions", z::array(subscription_schema()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: people_and_apps,
            permission: Permission { module: "apps", action: RoleAction::View },
            examples: vec![json!({})],
            handler: handler(subscription_list),
            ..defaults()
        }),
        subscription_tool(Tool {
            name: "webhooks.deliveries.list",
            title: "List webhook deliveries",
            description: "The delivery attempts for one subscription, newest first: the event, the attempt, the result and the receiver\u{2019}s status.",
            input: z::object([("subscriptionId", id()), ("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1.0).max(200.0).optional())]),
            output: z::object([("deliveries", z::array(delivery_schema())), ("cursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::App, PrincipalKind::User],
            permission: Permission { module: "apps", action: RoleAction::View },
            examples: vec![json!({ "subscriptionId": EXAMPLE_ID })],
            handler: handler(deliveries_list),
            ..defaults()
        }),
    ]
}

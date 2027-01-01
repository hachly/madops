// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::kit::not_a_guess;
use madops_base::record::{db_of, not_found};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::store::{NewObject, PlatformObject, create, find_here, list_all, save};
use crate::util::{defaults, id, platform_tool};

fn kind_of(name: &str) -> &'static str {
    let parts: Vec<&str> = name.split('.').collect();
    let joined = parts[..parts.len().saturating_sub(1)].join("-");
    let kind: String = joined.chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' { c } else { '-' }).collect();
    Box::leak(format!("later-{kind}").into_boxed_str())
}

fn with_id(o: &PlatformObject) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), Value::String(o.id.clone()));
    for (key, value) in o.data_map() {
        out.insert(key, value);
    }
    Value::Object(out)
}

async fn run(name: &'static str, kind: &'static str, action_class: ActionClass, values: Value, ctx: Ctx) -> Result<Value, Error> {
    let given = values.as_object().cloned().unwrap_or_default();
    let asked_id = given.get("id").and_then(Value::as_str).map(str::to_owned);
    if action_class == ActionClass::Read {
        if let Some(id) = asked_id {
            let Some(found) = find_here(&ctx, kind, &id, false, false).await? else { return Err(not_found().into()) };
            return Ok(with_id(&found));
        }
        let items: Vec<Value> = list_all(db_of(&ctx)?, kind).await?.iter().map(with_id).collect();
        return Ok(json!({ "items": items, "stage": "later" }));
    }
    if let Some(id) = asked_id {
        let Some(found) = find_here(&ctx, kind, &id, true, false).await? else { return Err(not_found().into()) };
        let mut data = found.data_map();
        let removed = if name.ends_with(".remove") { Value::Bool(true) } else { data.get("removed").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Bool(false)) };
        for (key, value) in given {
            data.insert(key, value);
        }
        data.insert("removed".into(), removed);
        let saved = save(&ctx, &found, Value::Object(data)).await?;
        return Ok(if saved == found { kept(&ctx, with_id(&saved)) } else { with_id(&saved) });
    }
    let mut data = Map::new();
    data.insert("tool".into(), Value::String(name.to_owned()));
    for (key, value) in given {
        data.insert(key, value);
    }
    data.insert("status".into(), json!("received"));
    let made = create(&ctx, NewObject::new(kind, Value::Object(data))).await?;
    Ok(with_id(&made))
}

fn later(name: &'static str, title: &'static str, description: &'static str, input: z::Schema, action_class: ActionClass, example: Value, permission: Permission) -> Tool {
    let kind = kind_of(name);
    platform_tool(Tool {
        name,
        title,
        description,
        input,
        output: z::object([("id", id().optional())]).loose(),
        tables: if action_class == ActionClass::Read { vec![] } else { vec!["platform_objects"] },
        action_class,
        permission,
        examples: vec![example],
        handler: handler(move |values: Value, ctx: Ctx| run(name, kind, action_class, values, ctx)),
        ..defaults()
    })
}

fn closed_until_built(tool: Tool) -> Tool {
    Tool { principals: vec![PrincipalKind::System], scope: ToolScope::Account, ..tool }
}

const VIEW: Permission = Permission { module: "contacts", action: RoleAction::View };

pub fn tools() -> Vec<Tool> {
    vec![
        closed_until_built(later("auth.device.sign-in", "Sign in to the team app", "Signs the team app on a phone in with a one-time code.", z::object([("code", not_a_guess(z::string()))]), ActionClass::Irreversible, json!({ "code": "123456" }), VIEW)),
        closed_until_built(later("auth.device.sign-out", "Sign out of the team app", "Use this only from the team phone app, when someone signs out on it: it records that phone as signed out of the team app and changes nothing else.", z::object([]), ActionClass::Irreversible, json!({}), VIEW)),
        later("mobile.working-set.manifest", "Read the offline working set", "The Records the team app keeps offline for you.", z::object([]), ActionClass::Read, json!({}), VIEW),
        closed_until_built(later(
            "notifications.push.register",
            "Register a phone for push",
            "Registers a phone to get your Notifications by push.",
            z::object([("token", not_a_guess(z::string())), ("platform", z::enumeration(&["ios", "android"]))]),
            ActionClass::Reversible,
            json!({ "token": "push-token", "platform": "ios" }),
            VIEW,
        )),
        later("mobile.links.resolve", "Resolve a link into the team app", "Answers which screen of the team app a link opens.", z::object([("url", z::string())]), ActionClass::Read, json!({ "url": "https://app.harbor.example/contacts" }), VIEW),
        closed_until_built(later(
            "branded-apps.configure",
            "Configure a branded team app",
            "Sets a Brand's own team app: its name, icon and colours.",
            z::object([]).loose(),
            ActionClass::Reversible,
            json!({ "name": "Harbor" }),
            Permission { module: "brands", action: RoleAction::ManageSettings },
        )),
        closed_until_built(later("branded-apps.build", "Build a branded team app", "Builds and publishes a Brand's own team app.", z::object([]).loose(), ActionClass::Reversible, json!({}), Permission { module: "brands", action: RoleAction::Publish })),
    ]
}

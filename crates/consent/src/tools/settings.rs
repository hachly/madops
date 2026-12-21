// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::json::same_value;
use madops_base::record::define::UNDO_TOOL;
use madops_base::record::util::{PRINCIPALS, configuration};
use madops_base::record::{forbidden, invalid, one, text};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::schemas::{consent_settings, setting_input};
use crate::scope::{db_of, log_object, scope_of};
use crate::settings::{FLOOR_YEARS, SETTINGS_KIND, load_scope, settings_out, write_settings};

fn input() -> z::Schema {
    z::object([
        (
            "doubleOptIn",
            z::object([("sms", setting_input(z::boolean())), ("email", setting_input(z::boolean())), ("whatsapp", setting_input(z::boolean()))]).partial().optional(),
        ),
        ("informationalOptOutsSpanChannels", setting_input(z::boolean()).optional()),
        ("recordingNotice", setting_input(z::string().trim().max(500)).optional()),
        ("aiDisclosure", setting_input(z::string().trim().max(500)).optional()),
        ("confirmationRequest", setting_input(z::string().trim().min(1)).optional()),
        ("evidenceRetentionYears", setting_input(z::whole_number()).optional()),
    ])
}

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(settings_out(&load_scope(db_of(&ctx)?, &scope_of(&ctx.tenant), false).await?))
}

fn number_of(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Null => 0.0,
        Value::String(s) => js::number(s),
        _ => f64::NAN,
    }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx.tenant);
    let mut given: Vec<(String, Value)> = Vec::new();
    for channel in ["sms", "email", "whatsapp"] {
        if let Some(s) = input.get("doubleOptIn").and_then(|d| d.get(channel)).filter(|s| madops_base::js::truthy(s)) {
            given.push((format!("doubleOptIn.{channel}"), s.clone()));
        }
    }
    for name in ["informationalOptOutsSpanChannels", "recordingNotice", "aiDisclosure", "confirmationRequest", "evidenceRetentionYears"] {
        if let Some(s) = input.get(name).filter(|s| madops_base::js::truthy(s)) {
            given.push((name.to_owned(), s.clone()));
        }
    }
    if given.is_empty() {
        return Err(invalid("doubleOptIn", "Name a setting to change.").into());
    }
    for (name, s) in &given {
        if name == "evidenceRetentionYears" && number_of(s.get("value").unwrap_or(&Value::Null)) < FLOOR_YEARS as f64 {
            return Err(invalid(name.clone(), format!("Consent evidence is kept at least {FLOOR_YEARS} years after its last use or withdrawal; that is the legal floor.")).into());
        }
        if scope.sub_account_id.is_some() && s.get("locked").is_some() {
            return Err(invalid(format!("{name}.locked"), "Only the Account locks a setting, at Account scope.").into());
        }
    }
    let loaded = load_scope(db, &scope, true).await?;
    if scope.sub_account_id.is_some() {
        let locked_here: Vec<&str> = given
            .iter()
            .filter(|(name, _)| loaded.account.settings.get(name).and_then(|s| s.get("locked")) == Some(&Value::Bool(true)))
            .map(|(name, _)| name.as_str())
            .collect();
        if !locked_here.is_empty() {
            let account = one(db, "SELECT name FROM accounts WHERE id = $1", &[text(&scope.account_id)]).await?.and_then(|r| r.str("name"));
            return Err(forbidden(
                format!(
                    "{} manages {} and locked it; ask {} to change it.",
                    account.clone().unwrap_or_else(|| "The Account".to_owned()),
                    locked_here.join(", "),
                    account.unwrap_or_else(|| "the Account".to_owned())
                ),
                None,
            )
            .into());
        }
    }
    let own = loaded.sub.as_ref().unwrap_or(&loaded.account);
    let mut next = own.settings.clone();
    for (name, s) in &given {
        let value = s.get("value").cloned().unwrap_or(Value::Null);
        let mut stored = Map::new();
        stored.insert("value".to_owned(), value);
        if scope.sub_account_id.is_none() {
            let locked = s.get("locked").cloned().or_else(|| own.settings.get(name).and_then(|o| o.get("locked")).filter(|l| !l.is_null()).cloned()).unwrap_or(Value::Bool(false));
            stored.insert("locked".to_owned(), locked);
        }
        next.insert(name.clone(), Value::Object(stored));
    }
    if same_value(&Value::Object(next.clone()), &Value::Object(own.settings.clone())) {
        return Ok(kept(&ctx, settings_out(&loaded)));
    }
    let version = write_settings(db, &scope.account_id, scope.sub_account_id.as_deref(), &next).await?;
    let before = own.stored.then(|| (json!({ "settings": own.settings }), own.version));
    log_object(
        &ctx,
        SETTINGS_KIND,
        &own.id,
        before.as_ref().map(|(value, version)| (value, *version)),
        (&json!({ "settings": next }), version),
        Some(scope.sub_account_id.as_deref()),
    );
    Ok(settings_out(&load_scope(db, &scope, false).await?))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "consent-settings.get",
            title: "Read the consent defaults",
            description: "The consent defaults: double opt-in per Channel, whether informational opt-outs cover every Channel, the double opt-in request sent for confirmation ({business} is the Sending business), the business’s own recording notice and AI disclosure (empty, the default, is off), and how long evidence is kept. At Account scope the Account’s defaults; in a Sub-account what applies there, with who set each and whether the Account locked it.",
            input: z::object([]),
            output: consent_settings(),
            scope: ToolScope::Either,
            action_class: ActionClass::Read,
            undo: UndoRule::none("Reads change nothing."),
            permission: Permission { module: "conversations", action: RoleAction::View },
            principals: PRINCIPALS.to_vec(),
            copy: configuration(),
            examples: vec![json!({})],
            handler: handler(get),
            ..Tool::default()
        },
        Tool {
            name: "consent-settings.update",
            title: "Change the consent defaults",
            description: "Changes consent defaults above the legal floor. At Account scope they apply to every Sub-account, and `locked` stops Sub-accounts changing them; in a Sub-account they tighten what the Account did not lock. Evidence is kept at least 6 years; the recording notice and the AI disclosure are the business’s own, and empty turns each off. It can be undone.",
            input: input(),
            output: consent_settings(),
            scope: ToolScope::Either,
            tables: vec!["consent_settings"],
            action_class: ActionClass::Reversible,
            undo: UndoRule::by(UNDO_TOOL),
            permission: Permission { module: "conversations", action: RoleAction::ManageSettings },
            principals: PRINCIPALS.to_vec(),
            copy: configuration(),
            examples: vec![
                json!({ "doubleOptIn": { "email": { "value": true } } }),
                json!({ "doubleOptIn": { "email": { "value": false } } }),
                json!({ "evidenceRetentionYears": { "value": 7 } }),
                json!({ "evidenceRetentionYears": { "value": 8 } }),
                json!({ "informationalOptOutsSpanChannels": { "value": true } }),
            ],
            handler: handler(update),
            ..Tool::default()
        },
    ]
}

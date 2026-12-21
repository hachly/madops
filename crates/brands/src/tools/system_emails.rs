// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, db_of, invalid, require_account_plan_feature};
use madops_base::shared::js;
use madops_base::shared::system_emails::{
    SYSTEM_EMAIL_FIELD_MEANINGS, SYSTEM_EMAIL_KINDS, SystemEmailKind, SystemEmailOverride, SystemEmailOverrides, canonical_system_emails, system_email_problem,
};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::deps::hosts;
use crate::shapes::{brand_tool, defaults, id};
use crate::store::{BrandState, load_brand, require_account_scope, served_settings};
use crate::tools::brands::{change_brand, text};

const MANAGED: &str = "A Brand's system emails are managed by the Account";

fn kind() -> Schema {
    z::enumeration(&SYSTEM_EMAIL_KINDS.map(SystemEmailKind::as_str))
}

fn system_emails() -> Schema {
    z::object([
        ("brandId", id()),
        (
            "emails",
            z::array(z::object([
                ("kind", kind()),
                ("description", z::string()),
                ("fields", z::array(z::object([("name", z::string()), ("meaning", z::string())]))),
                ("default", z::object([("subject", z::string()), ("body", z::string())])),
                ("override", z::object([("subject", z::string().nullable()), ("body", z::string().nullable())]).nullable()),
            ])),
        ),
    ])
}

fn emails_out(brand_id: &str, overrides: &SystemEmailOverrides) -> Value {
    let emails: Vec<Value> = SYSTEM_EMAIL_KINDS
        .iter()
        .map(|kind| {
            let fields: Vec<Value> = kind
                .fields()
                .iter()
                .map(|name| json!({ "name": name, "meaning": SYSTEM_EMAIL_FIELD_MEANINGS.iter().find(|(n, _)| n == name).map_or("", |(_, meaning)| *meaning) }))
                .collect();
            let default = kind.default_text();
            json!({
                "kind": kind.as_str(),
                "description": kind.purpose(),
                "fields": fields,
                "default": { "subject": default.subject, "body": default.body },
                "override": overrides.get(*kind).map(|o| json!({ "subject": o.subject, "body": o.body })),
            })
        })
        .collect();
    json!({ "brandId": brand_id, "emails": emails })
}

fn with(overrides: &SystemEmailOverrides, kind: SystemEmailKind, next: SystemEmailOverride) -> SystemEmailOverrides {
    let mut out = overrides.clone();
    match kind {
        SystemEmailKind::Invitation => out.invitation = Some(next),
        SystemEmailKind::PasswordReset => out.password_reset = Some(next),
        SystemEmailKind::SignInPaused => out.sign_in_paused = Some(next),
    }
    out
}

fn get() -> Tool {
    brand_tool(Tool {
        name: "brands.system-emails.get",
        title: "Read a Brand's system emails",
        description: "The staff sign-in emails a Brand sends in its own name (an invitation, a password reset, a paused sign-in): for each, what it is for, the merge fields it may use, its default subject and body, and the Brand's own wording where it has one. Only Account staff read them.",
        input: z::object([("brandId", id())]),
        output: system_emails(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "brands", action: RoleAction::View },
        examples: vec![json!({ "brandId": EXAMPLE_ID })],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, MANAGED)?;
            let hosts = hosts(&ctx)?;
            let brand = load_brand(db_of(&ctx)?, &hosts, &text(&input, "brandId").unwrap_or_default(), false).await?;
            let id = brand.id.clone();
            Ok(emails_out(&id, &served_settings(brand).state.system_emails))
        }),
        ..defaults()
    })
}

fn set() -> Tool {
    brand_tool(Tool {
        name: "brands.system-emails.set",
        for_agencies: true,
        title: "Reword one of a Brand's system emails",
        description: "Sets the subject, the body or both of one staff sign-in email the Brand sends (invitation, password-reset or sign-in-paused), in plain text with its merge fields such as {{brand.name}} and {{link}}; null puts one part back to the default, and reset: true puts both back. The body must keep {{link}}, the link the email is for; unknown merge fields are refused. Markup is never sent as markup: it shows as the characters written. Own words need a Plan with every Brand feature (Agency): on another they are refused, naming the Plan; putting the default back never is.",
        input: z::object([
            ("brandId", id()),
            ("kind", kind()),
            ("subject", z::string().max(1_000).nullable().optional()),
            ("body", z::string().max(20_000).nullable().optional()),
            ("reset", z::boolean().optional()),
        ]),
        output: system_emails(),
        tables: vec!["brands", "brand_settings"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "brands", action: RoleAction::ManageSettings },
        includes: vec![ACCOUNT_PLAN_LIMIT],
        examples: vec![
            json!({ "brandId": EXAMPLE_ID, "kind": "password-reset", "subject": "Choose a new {{brand.name}} password", "body": "Hi {{user.name}},\n\nOpen this link within an hour to choose a new password: {{link}}\n\nThe {{brand.name}} team" }),
            json!({ "brandId": EXAMPLE_ID, "kind": "invitation", "reset": true }),
        ],
        handler: handler(|input, ctx| async move {
            require_account_scope(&ctx, MANAGED)?;
            let reset = input.get("reset").and_then(Value::as_bool) == Some(true);
            let subject = input.get("subject");
            let body = input.get("body");
            if reset && (subject.is_some() || body.is_some()) {
                return Err(invalid("reset", "Reset puts the default subject and body back: leave out subject and body, or reset.").into());
            }
            if !reset && subject.is_none() && body.is_none() {
                return Err(invalid("body", "Give a subject, a body, or reset: true to put the default back.").into());
            }
            let Some(kind) = text(&input, "kind").as_deref().and_then(SystemEmailKind::parse) else { return Err(invalid("kind", "Choose a kind of email.").into()) };
            let given = SystemEmailOverride {
                subject: subject.and_then(Value::as_str).map(|s| js::trim(s).to_owned()),
                body: body.and_then(Value::as_str).map(|b| js::trim(&b.replace("\r\n", "\n")).to_owned()),
            };
            if let Some(problem) = system_email_problem(kind, &given) {
                return Err(invalid(problem.path, format!("{} The email is unchanged.", problem.message)).into());
            }
            if given.subject.is_some() || given.body.is_some() {
                require_account_plan_feature(&ctx, "branding", if given.body.is_some() { "body" } else { "subject" }).await?;
            }
            let hosts = hosts(&ctx)?;
            let brand_id = text(&input, "brandId").unwrap_or_default();
            let out = change_brand(&ctx, &hosts, &brand_id, |b| {
                let before = b.state.system_emails.get(kind).cloned().unwrap_or_default();
                let mut next = if reset { SystemEmailOverride::default() } else { before };
                if subject.is_some_and(Value::is_null) {
                    next.subject = None;
                }
                if body.is_some_and(Value::is_null) {
                    next.body = None;
                }
                if let Some(subject) = &given.subject {
                    next.subject = Some(subject.clone());
                }
                if let Some(body) = &given.body {
                    next.body = Some(body.clone());
                }
                let current = with(&b.state.system_emails, kind, next);
                BrandState { system_emails: canonical_system_emails(&serde_json::to_value(&current).unwrap_or(Value::Null)), ..b.state.clone() }
            })
            .await?;
            let id = out.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let brand = load_brand(db_of(&ctx)?, &hosts, &id, false).await?;
            Ok(emails_out(&id, &served_settings(brand).state.system_emails))
        }),
        ..defaults()
    })
}

pub fn system_email_tools() -> Vec<Tool> {
    vec![get(), set()]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::crypto::random_b64url;
use madops_base::js::date_parse;
use madops_base::kit::{app_link, sign_claims};
use madops_base::record::{forbidden, invalid, one, rows};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::invitations::{is_email, link_key, lowered_email};
use crate::auth::install_host;
use crate::sign_in::staff_realm;
use crate::store::invite_operator;
use crate::util::{INVITATION_LINK, db_now, defaults, hash, id, instant, migrator, not_copied, platform_of, platform_tool, request_host};

pub fn operator_key(text: &str) -> bool {
    (32..=128).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub async fn operator_key_invitation(m: &Db, ctx: &Ctx, key: &str) -> Result<Option<String>, Error> {
    let Some(brand_id) = ctx.tenant.brand_id.clone() else { return Ok(None) };
    if request_host(ctx).await?.is_none() || !staff_realm(m, &ctx.tenant.account_id).await? {
        return Ok(None);
    }
    let found = one(
        m,
        "SELECT id FROM platform_objects
      WHERE account_id = $1 AND kind = 'invitation' AND deleted_at IS NULL AND data->>'operator' = 'true'
        AND data->>'status' = 'waiting' AND data->>'brandId' = $2 AND data->>'linkHash' = $3",
        &[Param::from(ctx.tenant.account_id.as_str()), Param::from(brand_id), Param::from(hash(key))],
    )
    .await?;
    Ok(found.and_then(|r| r.str("id")))
}

async fn invite(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let platform = platform_of(&ctx)?;
    let m = migrator(&platform).await?;
    if !staff_realm(&m, &ctx.tenant.account_id).await? {
        return Err(forbidden("Our Operators are invited in our staff realm only.", None).into());
    }
    let given = input.get("email").and_then(Value::as_str).unwrap_or_default();
    let email = lowered_email(given);
    if !is_email(&email) {
        return Err(invalid("email", format!("\"{given}\" is not an email address.")).into());
    }
    let key_sha256 = input.get("keySha256").and_then(Value::as_str);
    if key_sha256.is_some_and(|k| !sha256_hex(k)) {
        return Err(invalid("keySha256", "Give the SHA-256 of the link's secret, as 64 lower-case hex digits.").into());
    }
    let host = match install_host(&platform) {
        Some(install) => Some(install),
        None => request_host(&ctx).await?,
    };
    let key = if key_sha256.is_none() { link_key(&ctx)? } else { None };
    if key_sha256.is_none() && (key.is_none() || host.is_none()) {
        return Err(ToolError::new(ErrorCode::Internal, "Invitation links are not set up on this server.").into());
    }
    let secret = key_sha256.is_none().then(|| random_b64url(32));
    let link_hash = key_sha256.map_or_else(|| hash(secret.as_deref().unwrap_or_default()), str::to_owned);
    let made = invite_operator(&ctx, &email, &link_hash).await?;
    let mut data = Map::new();
    data.insert("invitationId".into(), json!(made.id));
    data.insert("email".into(), json!(email));
    ctx.activity.event(BusinessEventInput { sub_account: LinePlace::Account, ..BusinessEventInput::new("operators.invited", data) });
    let mut link = Value::Null;
    if let (Some(secret), Some(key), Some(host)) = (&secret, &key, &host) {
        let token = sign_claims(key, &json!({ "k": INVITATION_LINK, "i": made.id, "h": host, "b": made.get("brandId"), "s": secret }));
        link = json!(app_link(host, &format!("/auth/invitations/open?token={token}"))?);
    }
    let mut out = Map::new();
    out.insert("id".into(), json!(made.id));
    out.insert("email".into(), made.get("email").cloned().unwrap_or(Value::Null));
    out.insert("expiresAt".into(), made.get("expiresAt").cloned().unwrap_or(Value::Null));
    out.insert("link".into(), link);
    Ok(Value::Object(out))
}

pub fn invite_tool() -> Tool {
    platform_tool(Tool {
        name: "operators.invite",
        title: "Invite one of our Operators",
        description: "Operators only, in our staff realm: invites someone by email to be one of our Operators, signing in on the staff realm's host with a passkey they register from the link. The link is answered here once (never emailed or kept): pass it on yourself. It works for 7 days. Given keySha256 (the SHA-256, hex, of a secret you made), the link is that bare secret instead, and none is answered. While the staff realm has no Operator, the install's migrate step invites the first one this way.",
        input: z::object([("email", z::string()), ("keySha256", z::string().max(200).optional())]),
        output: z::object([("id", id()), ("email", z::string()), ("expiresAt", instant()), ("link", z::string().nullable())]),
        shown_once: vec!["link"],
        tables: vec!["platform_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An Operator invitation stands until it is accepted or ends after 7 days."),
        scope: ToolScope::Account,
        permission: Permission { module: "operations", action: RoleAction::Create },
        principals: vec![PrincipalKind::Operator],
        copy: not_copied(),
        examples: vec![json!({ "email": "alex@staff.example" })],
        handler: handler(invite),
        ..defaults()
    })
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.as_str();
    let platform = platform_of(&ctx)?;
    let m = migrator(&platform).await?;
    if !staff_realm(&m, account_id).await? {
        return Err(forbidden("Our Operators are listed in our staff realm only.", None).into());
    }
    let operators = rows(&m, "SELECT id, email, name FROM users WHERE account_id = $1 AND deactivated_at IS NULL ORDER BY lower(email), id", &[Param::from(account_id)]).await?;
    let now = db_now(&ctx).await?;
    let waiting = rows(
        &m,
        "SELECT id, data->>'email' AS email, data->>'expiresAt' AS expires_at FROM platform_objects
          WHERE account_id = $1 AND kind = 'invitation' AND deleted_at IS NULL AND data->>'operator' = 'true' AND data->>'status' = 'waiting'
          ORDER BY created_at, id",
        &[Param::from(account_id)],
    )
    .await?;
    let invitations: Vec<Value> = waiting
        .iter()
        .filter(|o| o.str("expires_at").and_then(|at| date_parse(&at)).is_some_and(|at| at > now))
        .map(|o| json!({ "id": o.value("id"), "email": o.value("email"), "expiresAt": o.value("expires_at") }))
        .collect();
    let me = ctx.tenant.principal.id.clone();
    let is_me = operators.iter().any(|o| o.str("id").as_deref() == Some(me.as_str()));
    let operators: Vec<Value> = operators.iter().map(|o| json!({ "id": o.value("id"), "email": o.value("email"), "name": o.value("name") })).collect();
    Ok(json!({ "me": if is_me { json!(me) } else { Value::Null }, "operators": operators, "invitations": invitations }))
}

pub fn list_tool() -> Tool {
    platform_tool(Tool {
        name: "operators.list",
        title: "List our Operators",
        description: "Operators only, in our staff realm: who our Operators are (you among them, as me) and the Operator invitations still waiting.",
        input: z::object([]),
        output: z::object([
            ("me", id().nullable()),
            ("operators", z::array(z::object([("id", id()), ("email", z::string()), ("name", z::string())]))),
            ("invitations", z::array(z::object([("id", id()), ("email", z::string()), ("expiresAt", instant())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::Account,
        permission: Permission { module: "operations", action: RoleAction::View },
        principals: vec![PrincipalKind::Operator],
        copy: not_copied(),
        examples: vec![json!({})],
        handler: handler(list),
        ..defaults()
    })
}

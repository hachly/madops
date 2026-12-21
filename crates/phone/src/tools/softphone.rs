// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::secrets::secrets;
use madops_base::seams::declared::phone::{SoftphoneKey, SoftphoneToken};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{CONVERSATIONS_VIEW, Deps, Here, here, phone_tool, user_of};
use crate::store::by_key;
use crate::tools::numbers::SOFTPHONE_KEY_PURPOSE;

fn unavailable() -> Value {
    json!({ "available": false, "token": null, "identity": null, "expiresAt": null })
}

fn available(token: SoftphoneToken) -> Value {
    json!({ "available": true, "token": token.token, "identity": token.identity, "expiresAt": token.expires_at })
}

async fn token(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let user = user_of(&ctx);
    let account = by_key(db, &where_, "carrier-account", deps.carrier.provider(), false).await?;
    let key = account.as_ref().and_then(|a| a.data.get("softphoneKey")).filter(|k| k.is_object()).cloned();
    let (Some(user), Some(account), Some(key)) = (user, account, key) else { return Ok(unavailable()) };
    if !deps.carrier.offers("softphoneToken") {
        return Ok(unavailable());
    }
    let account_ref = account.str("account").unwrap_or("").to_owned();
    let key_id = key.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let secret = match key.get("secretId").and_then(Value::as_str) {
        None => None,
        Some(secret_id) => match secrets::get(db, secret_id, SOFTPHONE_KEY_PURPOSE).await? {
            None => return Ok(unavailable()),
            Some(secret) => Some(secret),
        },
    };
    match deps.carrier.softphone_token(&account_ref, &user, &SoftphoneKey { id: key_id, secret }).await {
        Some(signed) => Ok(available(signed?)),
        None => Ok(unavailable()),
    }
}

pub fn tools() -> Vec<Tool> {
    vec![phone_tool(Tool {
        name: "calls.softphone-token",
        title: "Get the softphone's carrier token",
        description: "A token for your own web softphone to the carrier's voice product, so your calls ring in the browser, valid for an hour (expiresAt). available is false, with no token, while the Sub-account has no number with the carrier yet or the carrier has no browser softphone. It rings calls only: calls are placed and changed with the calls tools.",
        input: z::object([]),
        output: z::object([("available", z::boolean()), ("token", z::string().nullable()), ("identity", z::string().nullable()), ("expiresAt", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        tables: vec![],
        answers_credential: Some(Some("a softphone token that makes and takes calls as the caller")),
        action_class: ActionClass::Read,
        permission: CONVERSATIONS_VIEW,
        principals: vec![PrincipalKind::User],
        examples: vec![json!({})],
        handler: handler(token),
        ..Tool::default()
    })]
}

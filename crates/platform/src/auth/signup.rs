// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::identity::APP_HOST_ORDER;
use madops_base::identity::provider::SocialProvider;
use madops_base::identity::zitadel::passthrough::Form;
use madops_base::kit::{not_a_guess, read_claims, sign_claims};
use madops_base::record::invalid;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use super::common::{
    claim_is, claim_number, claim_text, claims_of, hand_over, host_visitor, install_host, link_key, passwords, sign_back_providers, signup_hosts, text_of, trimmed_lower, unauthenticated,
    visitor_session,
};
use super::sessions::{contacts_view, tool, with_query};
use crate::sign_in::{Who, email_unconfirmed, sign_in_user};
use crate::util::{migrator, platform_of, platform_tool, request_host};

const SIGNUP_IDENTITY: &str = "signup-identity";
const SIGN_BACK: &str = "sign-back";
const SOCIAL: [&str; 3] = ["google", "microsoft", "apple"];
const SIGN_BACK_PROVIDERS: [&str; 2] = ["google", "apple"];
const CAME_FROM: [&str; 3] = ["source", "campaign", "landing"];
const ZITADEL_RETURN_URL_MAX: usize = 2048;

fn visitors() -> Vec<PrincipalKind> {
    vec![PrincipalKind::Visitor]
}

async fn on_signup_host(ctx: &Ctx) -> Result<String, Error> {
    let p = platform_of(ctx)?;
    match request_host(ctx).await? {
        Some(host) if signup_hosts(&p).contains(&host) => Ok(host),
        _ => Err(unauthenticated("Sign-up isn't open here.").into()),
    }
}

fn provider_of(input: &Value) -> Result<SocialProvider, Error> {
    let named = text_of(input, "provider").unwrap_or_default();
    SocialProvider::parse(named).ok_or_else(|| Error::other(format!("unknown provider {named}")))
}

async fn signup_providers(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = on_signup_host(&ctx).await?;
    let Some(service) = passwords(&ctx) else { return Ok(json!({ "providers": [] })) };
    let providers: Vec<&str> = match service.social_providers(&host).await {
        Some(listed) => listed?.into_iter().map(SocialProvider::as_str).collect(),
        None => Vec::new(),
    };
    Ok(json!({ "providers": providers }))
}

pub fn signup_providers_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([]),
        output: z::object([("providers", z::array(z::enumeration(&SOCIAL)))]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: visitors(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({})],
        handler: handler(signup_providers),
        ..tool("auth.signup-identity.providers")
    })
}

async fn signup_start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = on_signup_host(&ctx).await?;
    let unavailable = || Error::from(invalid("provider", "This way of signing up is not offered here."));
    let Some(service) = passwords(&ctx) else { return Err(unavailable()) };
    let provider = text_of(&input, "provider").unwrap_or_default();
    let back = |failed: bool| {
        let page = format!("https://{host}/sign-up");
        let mut form = Form::default();
        form.set("identity", provider);
        if failed {
            form.set("failed", "1");
        }
        for key in CAME_FROM {
            if let Some(value) = text_of(&input, key).filter(|value| !value.is_empty()) {
                form.set(key, value);
                if with_query(&page, &form)?.len() > ZITADEL_RETURN_URL_MAX {
                    form.delete(key);
                }
            }
        }
        with_query(&page, &form)
    };
    let started = match service.start_external(&host, provider, &back(false)?, &back(true)?).await {
        Some(found) => found?,
        None => None,
    };
    let Some(url) = started else { return Err(unavailable()) };
    Ok(json!({ "url": url }))
}

pub fn signup_start_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([
            ("provider", z::enumeration(&SOCIAL)),
            ("source", z::string().optional()),
            ("campaign", z::string().optional()),
            ("landing", z::string().optional()),
        ]),
        output: z::object([("url", z::string())]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: visitors(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({ "provider": "google" })],
        handler: handler(signup_start),
        ..tool("auth.signup-identity.start")
    })
}

async fn signup_read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = on_signup_host(&ctx).await?;
    ctx.activity.keep();
    let failed = || Error::from(unauthenticated("The sign-in did not go through; try again, or type your name and email."));
    let p = platform_of(&ctx)?;
    let (Some(service), Some(key)) = (passwords(&ctx), link_key(&p)) else { return Err(failed()) };
    let provider = provider_of(&input)?;
    let found = match service.identify_externally(&host, provider, text_of(&input, "code").unwrap_or_default()).await {
        Some(found) => found?,
        None => None,
    };
    let Some(found) = found else { return Err(failed()) };
    let proof = if found.verified {
        Some(sign_claims(
            &key,
            &json!({ "k": SIGNUP_IDENTITY, "e": found.email, "h": host, "s": visitor_session(&ctx), "x": ctx.now() + 2 * 3_600_000, "p": provider.as_str() }),
        ))
    } else {
        None
    };
    Ok(json!({ "name": found.name, "email": found.email, "verified": found.verified, "proof": proof }))
}

pub fn signup_read_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("provider", z::enumeration(&SOCIAL)), ("code", not_a_guess(z::string().min(1).max(4000)))]),
        output: z::object([("name", z::string().nullable()), ("email", z::string()), ("verified", z::boolean()), ("proof", z::string().nullable())]),
        shown_once: vec!["proof"],
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Reading an outside sign-in changes nothing."),
        principals: visitors(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({ "provider": "google", "code": "intent-id:intent-token" })],
        handler: handler(signup_read),
        ..tool("auth.signup-identity.read")
    })
}

async fn signup_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = request_host(&ctx).await?;
    let p = platform_of(&ctx)?;
    let claims = claims_of(link_key(&p).as_ref(), text_of(&input, "proof").unwrap_or_default());
    let x = claim_number(&claims, "x");
    let email = claim_text(&claims, "e");
    if !claim_is(&claims, "k", Some(SIGNUP_IDENTITY)) || email.is_none() || !claim_is(&claims, "h", host.as_deref()) || !claim_is(&claims, "s", Some(&visitor_session(&ctx))) || x.is_none_or(|x| x < ctx.now() as f64) {
        return Err(invalid("identity", "Your sign-in has expired. Continue with Google, Microsoft or Apple again, or use your email.").into());
    }
    let provider = claim_text(&claims, "p").filter(|p| SOCIAL.contains(p));
    Ok(json!({ "email": email, "provider": provider }))
}

pub fn signup_check_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("proof", not_a_guess(z::string().min(1).max(4000)))]),
        output: z::object([("email", z::string()), ("provider", z::enumeration(&SOCIAL).nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: visitors(),
        permission: contacts_view(),
        nested_in: Some(vec!["accounts.signup.create", "accounts.signup.card", "accounts.signup.identity.check"]),
        examples: vec![json!({ "proof": "proof-from-auth.signup-identity.read" })],
        handler: handler(signup_check),
        ..tool("auth.signup-identity.check")
    })
}

async fn on_install_host(ctx: &Ctx) -> Result<String, Error> {
    let p = platform_of(ctx)?;
    let host = request_host(ctx).await?;
    match (host, install_host(&p)) {
        (Some(host), Some(install)) if host == install => Ok(host),
        _ => Err(unauthenticated("Signing in with Google is not offered here.").into()),
    }
}

async fn sign_back_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    on_install_host(&ctx).await?;
    let p = platform_of(&ctx)?;
    let providers: Vec<&str> = sign_back_providers(&p, passwords(&ctx).as_ref()).await?.into_iter().map(SocialProvider::as_str).collect();
    Ok(json!({ "providers": providers }))
}

pub fn sign_back_providers_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([]),
        output: z::object([("providers", z::array(z::enumeration(&SIGN_BACK_PROVIDERS)))]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: visitors(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({})],
        handler: handler(sign_back_list),
        ..tool("auth.sign-back.providers")
    })
}

async fn sign_back_start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = on_install_host(&ctx).await?;
    let unavailable = || Error::from(invalid("provider", "This way of signing in is not offered here."));
    let p = platform_of(&ctx)?;
    let service = passwords(&ctx);
    let provider = provider_of(&input)?;
    let Some(service) = service else { return Err(unavailable()) };
    if !sign_back_providers(&p, Some(&service)).await?.contains(&provider) {
        return Err(unavailable());
    }
    let from = text_of(&input, "from").map(trimmed_lower);
    let back = |failed: bool| {
        let mut form = Form::default();
        form.set("provider", provider.as_str());
        if let Some(from) = &from {
            form.set("from", from);
        }
        if failed {
            form.set("failed", "1");
        }
        with_query(&format!("https://{host}/sign-in/social"), &form)
    };
    let started = match service.start_external(&host, provider.as_str(), &back(false)?, &back(true)?).await {
        Some(found) => found?,
        None => None,
    };
    let Some(url) = started else { return Err(unavailable()) };
    Ok(json!({ "url": url }))
}

pub fn sign_back_start_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("provider", z::enumeration(&SIGN_BACK_PROVIDERS)), ("from", z::string().min(1).max(253).optional())]),
        output: z::object([("url", z::string())]),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: visitors(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({ "provider": "google" })],
        handler: handler(sign_back_start),
        ..tool("auth.sign-back.start")
    })
}

#[derive(Clone)]
struct Place {
    account_id: String,
    user_id: String,
    brand_id: String,
    name: String,
    host: String,
}

async fn allowed(m: &Db, unconfirmed: &mut HashMap<String, bool>, place: &Place) -> Result<bool, Error> {
    let key = format!("{} {}", place.account_id, place.user_id);
    let held = match unconfirmed.get(&key) {
        Some(held) => *held,
        None => {
            let held = email_unconfirmed(m, &place.account_id, &place.user_id).await?;
            unconfirmed.insert(key, held);
            held
        }
    };
    if held {
        return Ok(false);
    }
    Ok(sign_in_user(m, &place.account_id, &place.brand_id, Who::UserId(&place.user_id)).await?.is_some())
}

async fn sign_back_read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = on_install_host(&ctx).await?;
    ctx.activity.keep();
    let failed = || Error::from(unauthenticated("The sign-in did not go through; try again, or sign in with your email and password at your own address."));
    let p = platform_of(&ctx)?;
    let (Some(service), Some(key)) = (passwords(&ctx), link_key(&p)) else { return Err(failed()) };
    let provider = provider_of(&input)?;
    let found = match service.identify_externally(&host, provider, text_of(&input, "code").unwrap_or_default()).await {
        Some(found) => found?,
        None => None,
    };
    let Some(found) = found else { return Err(failed()) };
    if !found.verified {
        return Err(unauthenticated("Your provider did not confirm this email. Sign in with your email and password at your own address.").into());
    }
    let m = migrator(&p).await?;
    let rows = m
        .query(
            &format!("SELECT u.account_id::text, u.id::text AS user_id, b.id::text AS brand_id, b.name, h.host
           FROM public.users u
           JOIN public.brands b ON b.account_id = u.account_id
           JOIN identity.hosts h ON h.account_id = b.account_id AND h.brand_id = b.id AND h.kind = 'app' AND h.removed_at IS NULL
          WHERE lower(u.email) = $1 AND u.deactivated_at IS NULL AND u.account_id IS DISTINCT FROM tenancy.install_account_id()
          ORDER BY u.account_id, b.is_default DESC, b.id, {APP_HOST_ORDER}
          LIMIT 200"),
            &[Param::from(found.email.as_str())],
        )
        .await?;
    let rows: Vec<Place> = rows
        .iter()
        .map(|row| Place { account_id: row.string("account_id"), user_id: row.string("user_id"), brand_id: row.string("brand_id"), name: row.string("name"), host: row.string("host") })
        .collect();
    let mut unconfirmed = HashMap::new();
    let from = text_of(&input, "from").map(trimmed_lower);
    let started = from.as_ref().and_then(|from| rows.iter().find(|row| row.host == *from));
    if let Some(started) = started {
        if allowed(&m, &mut unconfirmed, started).await? {
            let next = hand_over(&m, &started.account_id, &started.user_id, &started.brand_id, &started.host).await?;
            return Ok(json!({ "email": found.email, "next": next, "choices": [] }));
        }
    }
    let mut places: Vec<Place> = Vec::new();
    for row in &rows {
        if places.iter().any(|p| p.account_id == row.account_id) || !allowed(&m, &mut unconfirmed, row).await? {
            continue;
        }
        places.push(row.clone());
    }
    if let [only] = places.as_slice() {
        let next = hand_over(&m, &only.account_id, &only.user_id, &only.brand_id, &only.host).await?;
        return Ok(json!({ "email": found.email, "next": next, "choices": [] }));
    }
    let session = visitor_session(&ctx);
    let expires = ctx.now() + 10 * 60_000;
    let choices: Vec<Value> = places
        .iter()
        .map(|p| {
            let choice = sign_claims(&key, &json!({ "k": SIGN_BACK, "a": p.account_id, "u": p.user_id, "b": p.brand_id, "h": p.host, "i": host, "s": session, "x": expires }));
            json!({ "choice": choice, "name": p.name, "host": p.host })
        })
        .collect();
    Ok(json!({ "email": found.email, "next": null, "choices": choices }))
}

pub fn sign_back_read_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([
            ("provider", z::enumeration(&SIGN_BACK_PROVIDERS)),
            ("code", not_a_guess(z::string().min(1).max(4000))),
            ("from", z::string().min(1).max(253).optional()),
        ]),
        output: z::object([
            ("email", z::string()),
            ("next", z::string().nullable()),
            ("choices", z::array(z::object([("choice", z::string()), ("name", z::string()), ("host", z::string())]))),
        ]),
        shown_once: vec!["next", "choices"],
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A handover code is used once or expires within ten minutes."),
        principals: visitors(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({ "provider": "google", "code": "intent-id:intent-token" })],
        handler: handler(sign_back_read),
        ..tool("auth.sign-back.read")
    })
}

async fn sign_back_choose(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let host = on_install_host(&ctx).await?;
    ctx.activity.keep();
    let p = platform_of(&ctx)?;
    let key = link_key(&p);
    let read = key.as_ref().and_then(|key| read_claims(key, text_of(&input, "choice").unwrap_or_default()));
    let c = match read {
        Some(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    let text = |name: &str| claim_text(&c, name);
    let x = claim_number(&c, "x");
    let (Some(account_id), Some(user_id), Some(brand_id), Some(to)) = (text("a"), text("u"), text("b"), text("h")) else {
        return Err(unauthenticated("This choice has expired. Sign in with Google again.").into());
    };
    if !claim_is(&c, "k", Some(SIGN_BACK)) || !claim_is(&c, "i", Some(&host)) || !claim_is(&c, "s", Some(&visitor_session(&ctx))) || x.is_none_or(|x| x < ctx.now() as f64) {
        return Err(unauthenticated("This choice has expired. Sign in with Google again.").into());
    }
    let m = migrator(&p).await?;
    Ok(json!({ "next": hand_over(&m, account_id, user_id, brand_id, to).await? }))
}

pub fn sign_back_choose_tool() -> Tool {
    platform_tool(Tool {
        input: z::object([("choice", not_a_guess(z::string().min(1).max(4000)))]),
        output: z::object([("next", z::string())]),
        shown_once: vec!["next"],
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A handover code is used once or expires within ten minutes."),
        principals: visitors(),
        permission: contacts_view(),
        visitor: Some(host_visitor(false)),
        examples: vec![json!({ "choice": "choice-from-auth.sign-back.read" })],
        handler: handler(sign_back_choose),
        ..tool("auth.sign-back.choose")
    })
}

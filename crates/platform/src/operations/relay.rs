// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock, Mutex};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use hmac::{Hmac, KeyInit, Mac};
use madops_base::runtime::operations::operation_token;
use madops_base::context::{ChangeLine, Ctx, OutsideAgain, OutsideOptions, Place, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::crypto::random_b64url;
use madops_base::ids::random_uuid;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, normalize_numbers, same_value};
use madops_base::kit::{no_such_tool, secrets};
use madops_base::record::{db_of, forbidden, invalid};
use madops_base::runtime::CallOptions;
use madops_base::seams::declared::platform::{OwnPaymentsAsk, RELAY_OWN_PAYMENTS, RELAY_PROVIDERS, RelayLink, RelayLinkSource, RelayLinkState, own_payments_open};
use madops_base::seams::relay::{BackupEncryption, BackupId, BackupStart, ConnectAsk, EncryptionScheme, ExchangeAsk, ExchangeError, RelayError, RelayFilesPort, RelayStanding, connect_address, exchange_code, redirect_allowed};
use madops_base::secrets::PutSecret;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext, acting_user_of};
use madops_base::tool::{ActionClass, Permission, RoleAction, Surface, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::relay_link::{LinkOptions, PlatformRelayLink, RELAY_BACKUP, RELAY_CONNECTION, RELAY_KEY_PURPOSE, link_of, providers_of};
use crate::sign_in::staff_realm;
use crate::store::{NewObject, PlatformObject, create, list, save};
use crate::util::{defaults, instant, migrator, platform_of, platform_tool, request_host};

pub const RELAY_RETURN_PATH: &str = "/agency/settings/relay";
const STATE_MS: i64 = 10 * 60_000;
const PENDING_KEPT: usize = 20;
const INSTALL_OWNER_PREFIX: &str = "install-owner:";
const PRINCIPALS: [PrincipalKind; 4] = [PrincipalKind::Operator, PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant];

const NOT_OWNER: &str = "Only whoever may change provider settings in the Account this install's setup made, or an Operator of this install, connects it to a relay, switches a provider or disconnects it.";
const NOT_CONNECTED: &str = "This install is connected to no relay: connect it first.";
const NO_ANSWER: &str = "The relay did not answer, so nothing changed there. Try again in a moment.";

type OpenTurn = Shared<BoxFuture<'static, ()>>;

static OPEN_QUEUE: LazyLock<Mutex<OpenTurn>> = LazyLock::new(|| Mutex::new(futures::future::ready(()).boxed().shared()));

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Here,
    Through,
    No,
    NoFirstRun,
}

fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn link_here(ctx: &Ctx) -> Result<Arc<PlatformRelayLink>, Error> {
    link_of(&platform_of(ctx)?)
}

async fn owner_here(ctx: &Ctx, link: &PlatformRelayLink, read: bool) -> Result<Owner, Error> {
    let Some(first) = link.first_account().await? else { return Ok(Owner::NoFirstRun) };
    if ctx.tenant.principal.kind == PrincipalKind::Operator {
        if !read {
            return Ok(Owner::Here);
        }
        let staff = staff_realm(&migrator(&platform_of(ctx)?).await?, &ctx.tenant.account_id).await?;
        return Ok(if staff { Owner::Here } else { Owner::No });
    }
    if ctx.tenant.account_id != first {
        return Ok(Owner::No);
    }
    if read && !ctx.services.may_do("settings", RoleAction::ManageSettings).await? {
        return Ok(Owner::No);
    }
    Ok(Owner::Through)
}

async fn install_owner(ctx: &Ctx, link: &PlatformRelayLink) -> Result<Owner, Error> {
    match owner_here(ctx, link, false).await? {
        Owner::NoFirstRun => Err(no_such_tool().into()),
        Owner::No => Err(forbidden(NOT_OWNER, None).into()),
        owner => Ok(owner),
    }
}

fn install_owner_of(principal: &Principal) -> String {
    match acting_user_of(principal) {
        None => format!("{INSTALL_OWNER_PREFIX}{}", principal.id),
        Some(user) if principal.kind == PrincipalKind::User => format!("{INSTALL_OWNER_PREFIX}{user}"),
        Some(user) => format!("{INSTALL_OWNER_PREFIX}{user}:{}:{}", principal.kind.as_str(), principal.id),
    }
}

fn summary(state: Option<&RelayLinkState>) -> Value {
    let text = |value: Option<&String>| value.map_or(Value::Null, |v| Value::String(v.clone()));
    let mut out = Map::new();
    out.insert("connected".into(), Value::Bool(state.is_some()));
    out.insert("relay".into(), text(state.map(|s| &s.url)));
    out.insert("installId".into(), text(state.and_then(|s| s.install_id.as_ref())));
    out.insert("connectedAt".into(), text(state.and_then(|s| s.at.as_ref())));
    out.insert("providers".into(), state.map_or_else(|| Value::Object(Map::new()), |s| serde_json::to_value(&s.providers).unwrap_or(Value::Null)));
    Value::Object(out)
}

type Entry = fn(&Value, &Value) -> (Value, Value);

async fn through(ctx: &Ctx, link: &PlatformRelayLink, options: &LinkOptions, name: &'static str, input: Value, entry: Option<Entry>) -> Result<Value, Error> {
    let platform = platform_of(ctx)?;
    let install = migrator(&platform).await?.query_opt("SELECT tenancy.install_account_id()::text AS id", &[]).await?.and_then(|row| row.str("id"));
    let Some(install) = install else {
        return Err(ToolError::new(ErrorCode::Internal, "This server cannot reach the install's own Account, so nothing changed.").into());
    };
    let before = summary(link.state_now(options).await?.as_ref());
    let tenant = TenantContext::new(install.clone(), None, Principal::new(PrincipalKind::Operator, install_owner_of(&ctx.tenant.principal)), 1);
    let operation = format!("{INSTALL_OWNER_PREFIX}{}", ctx.operation_id.as_deref().map_or_else(random_uuid, |id| operation_token(&ctx.tenant, id).replace('/', ":")));
    let asked = input.clone();
    let ran = ctx
        .services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    let mut call = CallOptions::new(tenant, Surface::Rest);
                    call.operation_id = Some(json!(operation));
                    Ok(platform.runtime().run(name, asked, call).await.to_json())
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    if ran.get("ok") != Some(&Value::Bool(true)) {
        let error: ToolError = serde_json::from_value(ran.get("error").cloned().unwrap_or(Value::Null)).map_err(|e| Error::other(e.to_string()))?;
        return Err(error.into());
    }
    let answer = ran.get("data").cloned().unwrap_or(Value::Null);
    let (logged_before, logged_after) = match entry {
        Some(entry) => entry(&input, &answer),
        None => (before, summary(link.state_now(options).await?.as_ref())),
    };
    if same_value(&logged_before, &logged_after) {
        return Ok(kept(ctx, answer));
    }
    let object = |value: Value| match value {
        Value::Object(map) => Some(map),
        _ => None,
    };
    ctx.activity.change(ChangeLine {
        record_kind: format!("platform.{RELAY_CONNECTION}"),
        record_id: install,
        sub_account: Place::Account,
        before: object(logged_before),
        after: object(logged_after),
        version_before: Some(1),
        version_after: 2,
    });
    Ok(answer)
}

fn number(value: f64) -> Value {
    normalize_numbers(json!(value))
}

fn out(link: &PlatformRelayLink, options: &LinkOptions, state: Option<&RelayLinkState>, standing: Option<&RelayStanding>) -> Value {
    let text = |value: Option<&String>| value.map_or(Value::Null, |v| Value::String(v.clone()));
    let mut out = Map::new();
    out.insert("available".into(), Value::Bool(true));
    out.insert("connected".into(), Value::Bool(state.is_some()));
    out.insert("source".into(), state.map_or(Value::Null, |s| serde_json::to_value(s.source).unwrap_or(Value::Null)));
    out.insert("relay".into(), text(state.map(|s| &s.url)));
    out.insert("account".into(), state.map_or(Value::Null, |s| Value::String(format!("{}/account", s.url.trim_end_matches('/')))));
    out.insert("installId".into(), text(standing.map(|s| &s.install_id).or_else(|| state.and_then(|s| s.install_id.as_ref()))));
    out.insert("level".into(), text(standing.map(|s| &s.level).or_else(|| state.and_then(|s| s.level.as_ref()))));
    out.insert("connectedAt".into(), text(state.and_then(|s| s.at.as_ref())));
    out.insert(
        "balance".into(),
        match (standing, state) {
            (Some(standing), Some(_)) => json!({ "micros": number(standing.balance_micros), "currency": standing.currency }),
            _ => Value::Null,
        },
    );
    out.insert("suspended".into(), if state.is_none() { Value::Null } else { text(standing.and_then(|s| s.suspended.as_ref())) });
    let current = state.is_some_and(|s| link.current().is_some_and(|now| now.key.id == s.key.id));
    out.insert("problem".into(), if current { link.problem().map_or(Value::Null, |p| serde_json::to_value(p).unwrap_or(Value::Null)) } else { Value::Null });
    out.insert("defaultRelay".into(), text(options.default_url.as_ref()));
    let providers: Vec<Value> = RELAY_PROVIDERS
        .iter()
        .map(|provider| {
            let own = options.own.get(provider) == Some(&true);
            let relayed = state.is_some_and(|s| s.uses(*provider));
            let through = if relayed {
                "relay"
            } else if own {
                "own"
            } else {
                "none"
            };
            json!({ "provider": provider.as_str(), "through": through, "own": own })
        })
        .collect();
    out.insert("providers".into(), Value::Array(providers));
    Value::Object(out)
}

fn unavailable() -> Value {
    json!({
        "available": false,
        "connected": false,
        "source": null,
        "relay": null,
        "account": null,
        "installId": null,
        "level": null,
        "connectedAt": null,
        "balance": null,
        "suspended": null,
        "problem": null,
        "defaultRelay": null,
        "providers": [],
    })
}

fn fixed_refusal() -> Error {
    invalid("relay", "This install's relay is set in the server's settings (MADOS_RELAY_URL and MADOS_RELAY_KEY): change it there.").into()
}

async fn own_object(ctx: &Ctx) -> Result<Option<PlatformObject>, Error> {
    let db = db_of(ctx)?;
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('platform.relay-connection:' || tenancy.account_id()::text, 0))", &[]).await?;
    Ok(list(db, RELAY_CONNECTION, "o.sub_account_id IS NULL", &[]).await?.into_iter().next())
}

fn pending_of(object: Option<&PlatformObject>) -> Vec<Value> {
    object.and_then(|o| o.get("pending")).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn still_pending(object: Option<&PlatformObject>, now: i64) -> Vec<Value> {
    let live: Vec<Value> = pending_of(object).into_iter().filter(|p| text(p, "until").and_then(date_parse).is_some_and(|until| until > now)).collect();
    let skip = live.len().saturating_sub(PENDING_KEPT - 1);
    live.into_iter().skip(skip).collect()
}

fn digest_of(state: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(state.as_bytes()))
}

fn verifier_of(key: &[u8; 32], state: &str) -> Result<String, Error> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|e| Error::other(e.to_string()))?;
    mac.update(format!("relay-connect-pkce:{state}").as_bytes());
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

fn secret_of(object: Option<&PlatformObject>) -> Option<String> {
    object.and_then(|o| o.text("secretId")).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn providers_or_empty(object: Option<&PlatformObject>) -> Value {
    object.and_then(|o| o.get("providers")).filter(|p| !p.is_null()).cloned().unwrap_or_else(|| Value::Object(Map::new()))
}

async fn put_connection(ctx: &Ctx, before: Option<&PlatformObject>, data: Value) -> Result<Option<PlatformObject>, Error> {
    match before {
        Some(before) => Ok(Some(save(ctx, before, data).await?)),
        None => {
            create(ctx, NewObject::new(RELAY_CONNECTION, data).account()).await?;
            Ok(None)
        }
    }
}

async fn get_handler(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    let options = link.options().await?;
    if !matches!(owner_here(&ctx, &link, true).await?, Owner::Here | Owner::Through) {
        return Ok(unavailable());
    }
    let state = link.state_now(&options).await?;
    let current = state.as_ref().is_some_and(|s| link.current().is_some_and(|now| now.key.id == s.key.id));
    let standing = if current { link.standing().await } else { None };
    Ok(out(&link, &options, state.as_ref(), standing.as_ref()))
}

fn local_host(host: &str) -> bool {
    let loopback = ["127.0.0.1", "[::1]"].iter().any(|ip| host.strip_prefix(ip).is_some_and(|rest| rest.is_empty() || rest.starts_with(':')));
    host.starts_with("localhost") || host.ends_with(".localhost") || loopback
}

fn begun_entry(_input: &Value, begun: &Value) -> (Value, Value) {
    (Value::Null, json!({ "connectBegun": { "relay": begun.get("relay"), "returnsTo": begun.get("returnsTo") } }))
}

async fn start_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    let options = link.options().await?;
    let owner = install_owner(&ctx, &link).await?;
    if options.fixed.is_some() {
        return Err(fixed_refusal());
    }
    let Some(relay) = text(&input, "relay").map(str::to_owned).or_else(|| options.default_url.clone()) else {
        return Err(invalid("relay", "Give the relay's address: this deployment names none to offer.").into());
    };
    if !redirect_allowed(&relay) {
        return Err(invalid("relay", format!("{relay} is not a relay's address: give an https address.")).into());
    }
    let host = request_host(&ctx).await?;
    let returns_to = match text(&input, "returnsTo") {
        Some(given) => Some(given.to_owned()),
        None => host.as_ref().map(|host| format!("{}://{host}{RELAY_RETURN_PATH}", if local_host(host) { "http" } else { "https" })),
    };
    let Some(returns_to) = returns_to else {
        return Err(invalid("returnsTo", "Say where the relay sends the browser back with its code (returnsTo): this call came to none of this install's hosts.").into());
    };
    if !redirect_allowed(&returns_to) {
        return Err(invalid("returnsTo", format!("{returns_to} is not an address a relay sends a browser back to: give an https address.")).into());
    }
    if owner == Owner::Through {
        return through(&ctx, &link, &options, "relay-connection.start", json!({ "relay": relay, "returnsTo": returns_to }), Some(begun_entry)).await;
    }
    let state = random_b64url(24);
    let before = own_object(&ctx).await?;
    let now = ctx.now();
    let mut pending = still_pending(before.as_ref(), now);
    pending.push(json!({ "nonce": digest_of(&state), "until": iso_ms(now + STATE_MS), "relay": relay, "returnsTo": returns_to }));
    match &before {
        Some(before) => {
            let mut data = before.data_map();
            data.insert("pending".into(), Value::Array(pending));
            save(&ctx, before, Value::Object(data)).await?;
        }
        None => {
            let data = json!({
                "status": "new",
                "url": relay,
                "keyId": null,
                "secretId": null,
                "installId": null,
                "level": null,
                "providers": {},
                "by": ctx.tenant.principal.id,
                "at": null,
                "pending": pending,
            });
            create(&ctx, NewObject::new(RELAY_CONNECTION, data).account()).await?;
        }
    }
    let verifier = verifier_of(&link.key()?, &state)?;
    let address = connect_address(&relay, &ConnectAsk { redirect_uri: &returns_to, state: &state, verifier: &verifier });
    Ok(json!({ "address": address, "state": state, "relay": relay, "returnsTo": returns_to }))
}

async fn finish_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    let options = link.options().await?;
    let owner = install_owner(&ctx, &link).await?;
    if options.fixed.is_some() {
        return Err(fixed_refusal());
    }
    if owner == Owner::Through {
        return through(&ctx, &link, &options, "relay-connection.finish", input, None).await;
    }
    let started = own_object(&ctx).await?;
    let given_state = text(&input, "state").unwrap_or("").to_owned();
    let nonce = digest_of(&given_state);
    let now = ctx.now();
    let begun = pending_of(started.as_ref()).into_iter().find(|p| text(p, "nonce") == Some(nonce.as_str()) && text(p, "until").and_then(date_parse).is_some_and(|until| until >= now));
    let claims = begun.as_ref().and_then(|b| Some((text(b, "relay")?.to_owned(), text(b, "returnsTo")?.to_owned())));
    let Some((relay, returns_to)) = claims else {
        return Err(invalid("state", "This connect is not valid, has expired or was finished already. Start again with relay-connection.start.").into());
    };
    let spent = nonce.clone();
    ctx.keep(Box::new(move |kept: Db| {
        Box::pin(async move {
            kept.query(
                "SELECT (platform_object_put(o.id, o.kind, o.sub_account_id, o.user_id,
                     jsonb_set(o.data, '{pending}', COALESCE((SELECT jsonb_agg(p) FROM jsonb_array_elements(o.data->'pending') p WHERE p->>'nonce' <> $2), '[]'::jsonb)),
                     false, 'put')).id
             FROM platform_objects o WHERE o.kind = $1 AND o.account_id = tenancy.account_id() AND o.sub_account_id IS NULL AND o.deleted_at IS NULL",
                &[Param::from(RELAY_CONNECTION), Param::from(spent)],
            )
            .await?;
            Ok(())
        })
    }));
    let fetch = link.fetcher();
    let verifier = verifier_of(&link.key()?, &given_state)?;
    let code = text(&input, "code").unwrap_or("").to_owned();
    let (asked_relay, asked_return) = (relay.clone(), returns_to.clone());
    let exchanged = ctx
        .services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    let done = exchange_code(ExchangeAsk { relay: &asked_relay, fetch: fetch.as_ref(), code: &code, verifier: &verifier, redirect_uri: &asked_return }).await;
                    Ok(match done {
                        Ok(made) => json!({ "made": made }),
                        Err(ExchangeError::ConnectRefused(reason)) => json!({ "refused": reason }),
                        Err(ExchangeError::Failed(message)) => json!({ "failed": message }),
                    })
                })
            }),
            Some(OutsideOptions {
                limit_seconds: None,
                again: Err("A relay takes a code once, so whether this install was connected is read with relay-connection.get, and Connect is started again if it was not.".into()),
            }),
        )
        .await;
    let did_not_answer = |message: &str| -> Error { invalid("code", format!("The relay at {relay} did not answer the exchange, so nothing was connected: {message}")).into() };
    let exchanged = exchanged.map_err(|e| did_not_answer(&e.to_string()))?;
    if let Some(reason) = text(&exchanged, "refused") {
        return Err(invalid("code", format!("The relay refused the code: {reason}")).into());
    }
    if let Some(message) = text(&exchanged, "failed") {
        return Err(did_not_answer(message));
    }
    let made: madops_base::seams::relay::Connected = serde_json::from_value(exchanged.get("made").cloned().unwrap_or(Value::Null)).map_err(|e| did_not_answer(&e.to_string()))?;
    let db = db_of(&ctx)?;
    let before = own_object(&ctx).await?;
    if let Some(secret_id) = secret_of(before.as_ref()) {
        secrets::delete(db, &secret_id).await?;
    }
    let secret_id = secrets::put(db, PutSecret { purpose: RELAY_KEY_PURPOSE.into(), value: made.key.secret.clone(), sub_account_id: None }).await?;
    let now = ctx.now();
    let at = iso_ms(now);
    let providers = providers_or_empty(before.as_ref());
    let pending: Vec<Value> = still_pending(before.as_ref(), now).into_iter().filter(|p| text(p, "nonce") != Some(nonce.as_str())).collect();
    let data = json!({
        "status": "connected",
        "url": relay,
        "keyId": made.key.id,
        "secretId": secret_id,
        "installId": made.install_id,
        "level": made.level,
        "providers": providers,
        "by": ctx.tenant.principal.id,
        "at": at,
        "pending": pending,
    });
    put_connection(&ctx, before.as_ref(), data).await?;
    link.changed();
    let state = RelayLinkState {
        source: RelayLinkSource::Connect,
        url: relay,
        key: made.key,
        install_id: Some(made.install_id),
        level: Some(made.level),
        providers: providers_of(Some(&providers)),
        account_id: Some(ctx.tenant.account_id.clone()),
        at: Some(at),
    };
    Ok(out(&link, &options, Some(&state), None))
}

async fn disconnect_handler(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    let options = link.options().await?;
    let owner = install_owner(&ctx, &link).await?;
    if options.fixed.is_some() {
        return Err(fixed_refusal());
    }
    if owner == Owner::Through {
        return through(&ctx, &link, &options, "relay-connection.disconnect", json!({}), None).await;
    }
    let live = link.state_now(&options).await?;
    let db = db_of(&ctx)?;
    let before = own_object(&ctx).await?;
    if live.is_none() && before.as_ref().and_then(|b| b.text("status")) != Some("connected") {
        return Ok(kept(&ctx, out(&link, &options, None, None)));
    }
    if let Some(secret_id) = secret_of(before.as_ref()) {
        secrets::delete(db, &secret_id).await?;
    }
    let earlier = |key: &str| before.as_ref().and_then(|b| b.get(key)).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
    let url = live.as_ref().map(|l| Value::String(l.url.clone())).or_else(|| Some(earlier("url")).filter(|v| !v.is_null())).unwrap_or_else(|| json!(""));
    let install_id = live.as_ref().and_then(|l| l.install_id.clone()).map_or_else(|| earlier("installId"), Value::String);
    let level = live.as_ref().and_then(|l| l.level.clone()).map_or_else(|| earlier("level"), Value::String);
    let data = json!({
        "status": "disconnected",
        "url": url,
        "keyId": null,
        "secretId": null,
        "installId": install_id,
        "level": level,
        "providers": providers_or_empty(before.as_ref()),
        "by": ctx.tenant.principal.id,
        "at": iso_ms(ctx.now()),
        "pending": [],
    });
    put_connection(&ctx, before.as_ref(), data).await?;
    link.changed();
    Ok(out(&link, &options, None, None))
}

async fn switch_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    let options = link.options().await?;
    let owner = install_owner(&ctx, &link).await?;
    if options.fixed.is_some() {
        return Err(fixed_refusal());
    }
    if owner == Owner::Through {
        return through(&ctx, &link, &options, "relay-connection.switch", input, None).await;
    }
    let Some(live) = link.state_now(&options).await? else { return Err(invalid("provider", NOT_CONNECTED).into()) };
    let before = own_object(&ctx).await?;
    let Some(before) = before.filter(|b| b.text("status") == Some("connected")) else { return Err(invalid("provider", NOT_CONNECTED).into()) };
    let mut providers = before.get("providers").and_then(Value::as_object).cloned().unwrap_or_default();
    providers.insert(text(&input, "provider").unwrap_or("").to_owned(), Value::Bool(text(&input, "through") == Some("relay")));
    let providers = Value::Object(providers);
    let mut data = before.data_map();
    data.insert("providers".into(), providers.clone());
    let saved = save(&ctx, &before, Value::Object(data)).await?;
    let state = RelayLinkState { providers: providers_of(Some(&providers)), ..live };
    let now = out(&link, &options, Some(&state), None);
    if saved.version == before.version {
        return Ok(kept(&ctx, now));
    }
    link.changed();
    Ok(now)
}

fn files_here(link: &PlatformRelayLink) -> Result<Arc<dyn RelayFilesPort>, Error> {
    link.files().ok_or_else(|| invalid("id", "This install is connected to no relay, so it keeps no backup at one: connect it first.").into())
}

fn relay_json<T: Serialize>(done: Result<T, RelayError>) -> Value {
    match done {
        Ok(value) => json!({ "ok": serde_json::to_value(value).unwrap_or(Value::Null) }),
        Err(error) => {
            let kind = if error.is_refusal() {
                "refusal"
            } else if error.is_uncertain() {
                "uncertain"
            } else {
                "other"
            };
            json!({ "error": { "kind": kind, "message": error.message() } })
        }
    }
}

fn relay_said(path: &str, unknown: Option<&str>, kind: &str, message: &str) -> Error {
    match (kind, unknown) {
        ("refusal", _) => invalid(path, format!("The relay refused: {message}")).into(),
        ("uncertain", Some(unknown)) => invalid(path, format!("The relay did not answer, so {unknown}")).into(),
        _ => invalid(path, NO_ANSWER).into(),
    }
}

fn relay_answer(done: Result<Value, Error>, path: &str, unknown: Option<&str>) -> Result<Value, Error> {
    let done = done.map_err(|_| relay_said(path, unknown, "other", ""))?;
    match done.get("error") {
        Some(error) => Err(relay_said(path, unknown, text(error, "kind").unwrap_or("other"), text(error, "message").unwrap_or(""))),
        None => Ok(done.get("ok").cloned().unwrap_or(Value::Null)),
    }
}

fn direct<T: Serialize>(done: Result<T, RelayError>, path: &str) -> Result<Value, Error> {
    relay_answer(Ok(relay_json(done)), path, None)
}

fn backup_started_entry(input: &Value, started: &Value) -> (Value, Value) {
    (Value::Null, json!({ "backupStarted": { "id": started.get("id"), "name": input.get("name"), "bytes": input.get("bytes") } }))
}

async fn backup_start_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    if install_owner(&ctx, &link).await? == Owner::Through {
        let options = link.options().await?;
        return through(&ctx, &link, &options, "relay-backups.start", input, Some(backup_started_entry)).await;
    }
    let files = files_here(&link)?;
    let sha256 = text(&input, "sha256").unwrap_or("").to_owned();
    if !(sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))) {
        return Err(invalid("sha256", "Give the file's SHA-256 as 64 hexadecimal characters, in lower case.").into());
    }
    let name = text(&input, "name").unwrap_or("").to_owned();
    let bytes = input.get("bytes").and_then(Value::as_f64).unwrap_or(0.0);
    let scheme = text(&input, "scheme").unwrap_or("").to_owned();
    let key_hint = text(&input, "keyHint").map(str::to_owned);
    let ask = BackupStart {
        name: name.clone(),
        bytes,
        sha256: sha256.clone(),
        encryption: BackupEncryption { scheme: if scheme == "age-v1" { EncryptionScheme::AgeV1 } else { EncryptionScheme::Other }, key_hint: key_hint.clone() },
    };
    let done = ctx
        .services
        .outside(
            Box::new(move |_| Box::pin(async move { Ok(relay_json(files.backup_start(&ask).await)) })),
            Some(OutsideOptions { limit_seconds: None, again: Err("A relay starts another backup each time it is asked, so whether this one was started is read with relay-backups.list.".into()) }),
        )
        .await;
    let started = relay_answer(done, "name", None)?;
    let id = started.get("id").cloned().unwrap_or(Value::Null);
    let upload_url = started.get("uploadUrl").cloned().unwrap_or(Value::Null);
    let data = json!({
        "relayId": id,
        "name": name,
        "bytes": input.get("bytes"),
        "sha256": sha256,
        "scheme": scheme,
        "keyHint": key_hint,
        "status": "started",
        "by": ctx.tenant.principal.id,
        "at": iso_ms(ctx.now()),
    });
    create(&ctx, NewObject::new(RELAY_BACKUP, data).account()).await?;
    Ok(json!({ "id": id, "uploadUrl": upload_url }))
}

async fn backup_list_handler(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    install_owner(&ctx, &link).await?;
    let files = files_here(&link)?;
    let kept_there = direct(files.backups().await, "id")?;
    let backups: Vec<Value> = kept_there
        .as_array()
        .into_iter()
        .flatten()
        .map(|b| {
            let encryption = b.get("encryption");
            json!({
                "id": b.get("id"),
                "name": b.get("name"),
                "bytes": b.get("bytes"),
                "sha256": b.get("sha256"),
                "scheme": encryption.and_then(|e| e.get("scheme")),
                "keyHint": encryption.and_then(|e| e.get("keyHint")).cloned().unwrap_or(Value::Null),
                "createdAt": b.get("createdAt"),
            })
        })
        .collect();
    Ok(normalize_numbers(json!({ "backups": backups })))
}

async fn backup_fetch_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    install_owner(&ctx, &link).await?;
    let files = files_here(&link)?;
    let id = text(&input, "id").unwrap_or("").to_owned();
    Ok(normalize_numbers(direct(files.backup_fetch(&BackupId { id }).await, "id")?))
}

fn backup_deleted_entry(input: &Value, _answer: &Value) -> (Value, Value) {
    (json!({ "backup": input.get("id") }), Value::Null)
}

async fn backup_delete_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    if install_owner(&ctx, &link).await? == Owner::Through {
        let options = link.options().await?;
        return through(&ctx, &link, &options, "relay-backups.delete", input, Some(backup_deleted_entry)).await;
    }
    let files = files_here(&link)?;
    let id = text(&input, "id").unwrap_or("").to_owned();
    let ask = BackupId { id: id.clone() };
    let done = ctx
        .services
        .outside(Box::new(move |_| Box::pin(async move { Ok(relay_json(files.backup_delete(&ask).await)) })), Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) }))
        .await;
    relay_answer(done, "id", Some("whether it deleted the backup is not known: list the backups with relay-backups.list to see, or delete it again."))?;
    let recorded = list(db_of(&ctx)?, RELAY_BACKUP, "o.sub_account_id IS NULL AND o.data->>'relayId' = $2 AND o.data->>'status' = 'started'", &[Param::from(id.as_str())]).await?.into_iter().next();
    let Some(recorded) = recorded else { return Ok(kept(&ctx, json!({ "deleted": true }))) };
    let mut data = recorded.data_map();
    data.insert("status".into(), json!("deleted"));
    data.insert("by".into(), json!(ctx.tenant.principal.id));
    data.insert("at".into(), json!(iso_ms(ctx.now())));
    save(&ctx, &recorded, Value::Object(data)).await?;
    Ok(json!({ "deleted": true }))
}

fn opened_entry(_input: &Value, opened: &Value) -> (Value, Value) {
    (Value::Null, json!({ "ownPaymentsOpened": opened.get("providerAccountId") }))
}

async fn kept_payments(m: &Db) -> Result<Option<Value>, Error> {
    let found = m
        .query_opt(
            "SELECT data->>'providerAccountId' AS id, data->>'onboardingUrl' AS url FROM platform_objects WHERE kind = $1 AND sub_account_id IS NULL AND deleted_at IS NULL AND account_id = tenancy.install_account_id() LIMIT 1",
            &[Param::from(RELAY_OWN_PAYMENTS)],
        )
        .await?;
    Ok(found.map(|row| json!({ "providerAccountId": row.str("id"), "onboardingUrl": row.str("url") })))
}

fn take_turn() -> (OpenTurn, tokio::sync::oneshot::Sender<()>) {
    let (done, finished) = tokio::sync::oneshot::channel::<()>();
    let mine: OpenTurn = async move {
        if finished.await.is_err() {
            std::future::pending::<()>().await;
        }
    }
    .boxed()
    .shared();
    let mut queue = OPEN_QUEUE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let before = queue.clone();
    let waits = before.clone();
    *queue = async move {
        waits.await;
        mine.await;
    }
    .boxed()
    .shared();
    (before, done)
}

async fn payments_open_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let link = link_here(&ctx)?;
    let owner = install_owner(&ctx, &link).await?;
    if owner == Owner::Through {
        let options = link.options().await?;
        return through(&ctx, &link, &options, "relay-payments.open", input, Some(opened_entry)).await;
    }
    if link.current().is_none() {
        return Err(invalid("label", "This install is connected to no relay that holds payments: connect it first.").into());
    }
    let platform = platform_of(&ctx)?;
    let Some(open) = own_payments_open(&platform.seams) else {
        return Err(Error::other("No OwnPaymentsOpen is registered, so relay-payments.open cannot open the account."));
    };
    let (before, release) = take_turn();
    ctx.keep(Box::new(move |_| {
        Box::pin(async move {
            let _ = release.send(());
            Ok(())
        })
    }));
    let first = link.first_account().await?;
    let ask = OwnPaymentsAsk { account_id: first.unwrap_or_else(|| ctx.tenant.account_id.clone()), label: text(&input, "label").map(str::to_owned), country: text(&input, "country").map(str::to_owned) };
    let found = ctx
        .services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    before.await;
                    if let Some(already) = kept_payments(&migrator(&platform).await?).await? {
                        return Ok(json!({ "already": already }));
                    }
                    let opened = open.open(&ask).await?;
                    Ok(json!({ "opened": { "providerAccountId": opened.provider_account_id, "onboardingUrl": opened.onboarding_url } }))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) }),
        )
        .await
        .map_err(|e| -> Error { invalid("label", format!("The relay did not open the account: {e}")).into() })?;
    if let Some(already) = found.get("already") {
        return Ok(kept(&ctx, already.clone()));
    }
    let opened = found.get("opened").cloned().unwrap_or(Value::Null);
    let db = db_of(&ctx)?;
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('platform.relay-own-payments:' || tenancy.account_id()::text, 0))", &[]).await?;
    if let Some(meanwhile) = list(db, RELAY_OWN_PAYMENTS, "o.sub_account_id IS NULL", &[]).await?.into_iter().next() {
        return Ok(kept(&ctx, json!({ "providerAccountId": meanwhile.get("providerAccountId"), "onboardingUrl": meanwhile.get("onboardingUrl") })));
    }
    let data = json!({
        "providerAccountId": opened.get("providerAccountId"),
        "onboardingUrl": opened.get("onboardingUrl"),
        "by": ctx.tenant.principal.id,
        "at": iso_ms(ctx.now()),
    });
    create(&ctx, NewObject::new(RELAY_OWN_PAYMENTS, data).account()).await?;
    Ok(opened)
}

fn provider() -> z::Schema {
    z::enumeration(&RELAY_PROVIDERS.map(|p| p.as_str()))
}

fn connection() -> z::Schema {
    z::object([
        ("available", z::boolean()),
        ("connected", z::boolean()),
        ("source", z::enumeration(&["settings", "connect"]).nullable()),
        ("relay", z::string().nullable()),
        ("account", z::string().nullable()),
        ("installId", z::string().nullable()),
        ("level", z::string().nullable()),
        ("connectedAt", instant().nullable()),
        ("balance", z::object([("micros", z::number()), ("currency", z::string())]).nullable()),
        ("suspended", z::string().nullable()),
        ("problem", z::enumeration(&["key", "suspended", "balance"]).nullable()),
        ("defaultRelay", z::string().nullable()),
        ("providers", z::array(z::object([("provider", provider()), ("through", z::enumeration(&["relay", "own", "none"])), ("own", z::boolean())]))),
    ])
}

fn backup() -> z::Schema {
    z::object([
        ("id", z::string()),
        ("name", z::string()),
        ("bytes", z::number()),
        ("sha256", z::string()),
        ("scheme", z::string()),
        ("keyHint", z::string().nullable()),
        ("createdAt", instant()),
    ])
}

const MANAGE_SETTINGS: Permission = Permission { module: "settings", action: RoleAction::ManageSettings };

fn changing(tool: Tool) -> Tool {
    platform_tool(Tool { scope: ToolScope::Account, permission: MANAGE_SETTINGS, operator_own: true, principals: PRINCIPALS.to_vec(), self_hosting: true, ..tool })
}

pub fn tools() -> Vec<Tool> {
    vec![
        platform_tool(Tool {
            name: "relay-connection.get",
            title: "Read this install's relay connection",
            description: "For whoever may change this install's provider settings, in the Account its setup made or as an Operator of this install (anyone else, and an install that cannot connect, is answered available: false and nothing more): whether this self-hosted install is connected to a relay (a service that reaches providers for it: AI, numbers, calls, texts and email), where the connection comes from (the server's settings, or Connect), the relay's address and its page for this install's usage, the prepaid balance and the level the relay reports (instant or approved), why the relay suspended it if it did, why sends through it wait now (problem: its key is refused, it is suspended, or the balance is empty), and for each provider whether it goes through the relay or the server's own settings. Never the relay key.",
            input: z::object([]),
            output: connection(),
            scope: ToolScope::Account,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "operations", action: RoleAction::View },
            caller_own: true,
            principals: PRINCIPALS.to_vec(),
            self_hosting: true,
            examples: vec![json!({})],
            handler: handler(get_handler),
            ..defaults()
        }),
        changing(Tool {
            name: "relay-connection.start",
            title: "Start connecting this install to a relay",
            description: "Only for whoever may change this install's provider settings (in the Account its setup made, or as an Operator of this install): begins Connect and answers the address to open in a browser at the relay, where the Owner signs in and agrees. Opening it tells the relay only where to send the browser back (this install's settings page) and nothing else: no name, no count, no key. The relay then returns with a code and this state for relay-connection.finish. Give `relay` to name the relay's address; without it, the one this deployment offers. Give `returnsTo` to name the page the relay sends the browser back to; without it, this install's relay settings page on the host the call came to. Usage through a relay is paid from a prepaid balance kept at the relay.",
            input: z::object([("relay", z::string().trim().min(1).max(500).optional()), ("returnsTo", z::string().trim().min(1).max(500).optional())]),
            output: z::object([("address", z::string()), ("state", z::string()), ("relay", z::string()), ("returnsTo", z::string())]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A connect that is started and never finished connects nothing, and the next start replaces it."),
            examples: vec![json!({}), json!({ "relay": "https://relay.example.com" }), json!({ "returnsTo": "https://app.example.com/agency/settings/relay" })],
            handler: handler(start_handler),
            ..defaults()
        }),
        changing(Tool {
            name: "relay-connection.finish",
            title: "Finish connecting this install to a relay",
            description: "Only for whoever may change this install's provider settings (in the Account its setup made, or as an Operator of this install): takes the code and the state the relay sent the browser back with, checks the state is one this install's Owner began a connect with here, exchanges the code with the relay server to server for this install's relay key, and keeps the key sealed. From then on AI, numbers, calls, texts, email and what else the relay serves go through it, with no restart. Answers the connection, never the key. A code works once: after a refusal, start again.",
            input: z::object([("code", z::string().min(1).max(2000)), ("state", z::string().min(8).max(512))]),
            output: connection(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Disconnect it with relay-connection.disconnect: the relay has given the key out."),
            examples: vec![json!({ "code": "code-from-the-relay", "state": "state-from-connect-start" })],
            handler: handler(finish_handler),
            ..defaults()
        }),
        changing(Tool {
            name: "relay-connection.disconnect",
            title: "Disconnect this install from its relay",
            description: "Only for whoever may change this install's provider settings (in the Account its setup made, or as an Operator of this install): forgets this install's relay key and sends the relay nothing more. Each provider then goes through the server's own settings for it, or is not set up, with no restart. The balance stays at the relay, and connecting again later takes it up.",
            input: z::object([]),
            output: connection(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Connect again with relay-connection.start: the key was deleted."),
            examples: vec![json!({})],
            handler: handler(disconnect_handler),
            ..defaults()
        }),
        changing(Tool {
            name: "relay-connection.switch",
            title: "Switch a provider between the relay and the server's own settings",
            description: "Only for whoever may change this install's provider settings, while connected: sends one provider (ai: our models; phone: numbers, calls, texts and MMS; email: our sending; networks: where a new sign-in to a network goes, the accounts already connected staying with whatever signed them in) through the relay, or through the server's own settings for it (own), from the next call on. Switching to own a provider the server has no settings for leaves it not set up.",
            input: z::object([("provider", provider()), ("through", z::enumeration(&["relay", "own"]))]),
            output: connection(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Set it again the other way."),
            examples: vec![json!({ "provider": "email", "through": "own" }), json!({ "provider": "email", "through": "relay" })],
            handler: handler(switch_handler),
            ..defaults()
        }),
        changing(Tool {
            name: "relay-backups.start",
            title: "Start keeping a backup at the relay",
            description: "Only for whoever may change this install's provider settings (in the Account its setup made, or as an Operator of this install): declares a backup the Owner has already encrypted (its file name, size in bytes and SHA-256, and how it was encrypted: scheme age-v1 for the age format, or other, with an optional keyHint naming the key for a later restore, never the key) and answers the one-time address its bytes are sent to with PUT within 15 minutes, as application/octet-stream. The bytes go straight to the relay, never through this install's tools, and the relay refuses a file that is not encrypted or is not exactly what was declared. Encrypt with a key only you hold: the relay cannot read what it keeps, and neither can anyone without that key.",
            input: z::object([
                ("name", z::string().trim().min(1).max(200)),
                ("bytes", z::number().int().min(1).max(1_000_000_000_000_i64)),
                ("sha256", z::string().min(1).max(64)),
                ("scheme", z::enumeration(&["age-v1", "other"])),
                ("keyHint", z::string().trim().min(1).max(200).optional()),
            ]),
            output: z::object([("id", z::string()), ("uploadUrl", z::string())]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Delete it with relay-backups.delete."),
            examples: vec![json!({ "name": "madops-2026-11-10.sql.age", "bytes": 1048576, "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "scheme": "age-v1", "keyHint": "owner-2026" })],
            handler: handler(backup_start_handler),
            ..defaults()
        }),
        changing(Tool {
            name: "relay-backups.list",
            title: "List the backups kept at the relay",
            description: "Only for whoever may change this install's provider settings (in the Account its setup made, or as an Operator of this install): the backups the relay keeps for this install now, each with its name, size, SHA-256, how it was encrypted and when it arrived. One started whose bytes never arrived is not among them.",
            input: z::object([]),
            output: z::object([("backups", z::array(backup()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            examples: vec![json!({})],
            handler: handler(backup_list_handler),
            ..defaults()
        }),
        changing(Tool {
            name: "relay-backups.fetch",
            title: "Get a backup's download address",
            description: "Only for whoever may change this install's provider settings (in the Account its setup made, or as an Operator of this install): an address this install's server downloads one backup's bytes from for 15 minutes, with its size and SHA-256 to check them by. The bytes are as they were sent: encrypted, and readable only with the Owner's key.",
            input: z::object([("id", z::string().min(1).max(200))]),
            output: z::object([("url", z::string()), ("expiresAt", instant()), ("bytes", z::number()), ("sha256", z::string())]),
            tables: vec![],
            action_class: ActionClass::Read,
            examples: vec![json!({ "id": "b_example" })],
            handler: handler(backup_fetch_handler),
            ..defaults()
        }),
        changing(Tool {
            name: "relay-backups.delete",
            title: "Delete a backup kept at the relay",
            description: "Only for whoever may change this install's provider settings (in the Account its setup made, or as an Operator of this install): the relay removes one backup. It cannot be brought back; a relay never removes one by itself to make room.",
            input: z::object([("id", z::string().min(1).max(200))]),
            output: z::object([("deleted", z::boolean())]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A deleted backup is gone from the relay: send it again with relay-backups.start."),
            examples: vec![json!({ "id": "b_example" })],
            handler: handler(backup_delete_handler),
            ..defaults()
        }),
        changing(Tool {
            name: "relay-payments.open",
            title: "Open this install's own payment account at its relay",
            description: "Only for whoever may change this install's provider settings (in the Account its setup made, or as an Operator of this install): opens the install's own business's account on the relay's payment platform, the account its plan fees and its Accounts' Wallet top-ups by card are paid into, and answers the page where the business finishes the provider's onboarding. Opened once: asked again, it answers the account it opened. Billing takes its Plans' fees through it from the server's next start. The money is the business's: the relay takes no fee and holds none of it.",
            input: z::object([("label", z::string().trim().min(1).max(200).optional()), ("country", z::string().trim().length(2).optional())]),
            output: z::object([("providerAccountId", z::string()), ("onboardingUrl", z::string())]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An account opened at the provider stays the business's; close it at the provider."),
            examples: vec![json!({ "label": "Harbor Digital", "country": "US" })],
            handler: handler(payments_open_handler),
            ..defaults()
        }),
    ]
}

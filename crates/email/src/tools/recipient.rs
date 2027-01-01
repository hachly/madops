// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, js_cmp, same_value};
use madops_base::kit::{LinkRequest, account_now, bearer_text};
use madops_base::kit::signed::claims_part;
use madops_base::params;
use madops_base::record::country::place_language;
use madops_base::record::kinds::records_with;
use madops_base::record::{PRINCIPALS, Place, db_of, derived_id, forbidden, invalid, json_object, one, place_of, record_tool, rows};
use madops_base::seams::declared::brands::brands;
use madops_base::shared::email_layout::{SystemEmailAction, SystemEmailInput};
use madops_base::shared::js;
use madops_base::runtime::CallOptions;
use madops_base::shared::words;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, Permission, PublicToken, RoleAction, Surface, Tool, VisitorEntry, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{call_tool, pass_up, sender_name, sub_account_name};
use crate::objects::{PREFERENCES, load_row, log_change_json};
use crate::providers::email;
use crate::schemas::preferences;
use crate::system_email::{FramedEmail, SystemFrame, frame_system_email};
use crate::tokens::{LINK_TOKEN_KIND, LinkClaims, link_expiry, link_url, read_link};
use crate::tools::domains::ready_sender;
use crate::tools::sending::{NewEmail, insert_email, link_token, recipient_origin};
use madops_base::json::text_of as s;

const EXPIRED: &str = "This confirmation link has expired. Ask again from the preferences link in an email.";
pub const NOT_VALID: &str = "This link is not valid. Open it again from the email.";

fn with_visitors() -> Vec<PrincipalKind> {
    let mut out = PRINCIPALS.to_vec();
    out.push(PrincipalKind::Visitor);
    out
}

fn link_of(input: &Value) -> Option<PublicToken> {
    let token = input.get("token").and_then(Value::as_str)?;
    Some(PublicToken { kind: LINK_TOKEN_KIND.into(), value: claims_part(token).to_owned() })
}

fn claims_of(ctx: &Ctx, place: &Place, token: &str, purposes: &[&str]) -> Result<LinkClaims, Error> {
    let claims = read_link(email().link_key(), token).filter(|c| purposes.contains(&c.purpose.as_str()) && c.sub_account_id == place.sub_account_id);
    let Some(claims) = claims else { return Err(invalid("token", NOT_VALID).into()) };
    if link_expiry(&claims.purpose, claims.at).is_some_and(|expiry| expiry <= ctx.now() as f64) {
        return Err(invalid("token", EXPIRED).into());
    }
    Ok(claims)
}

async fn prefs_row(db: &Db, place: &Place, address: &str, lock: bool) -> Result<Value, Error> {
    let kept = rows(db, "SELECT id FROM email_preferences WHERE sub_account_id = $1 AND account_id = $2 AND address = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), address]).await?;
    let id = kept.first().map_or_else(|| derived_id(&["email-preferences", &place.account_id, &place.sub_account_id, address]), |row| row.string("id"));
    if lock {
        db.query(
            "INSERT INTO email_preferences (sub_account_id, account_id, id, address) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), address],
        )
        .await?;
    }
    Ok(match load_row(db, place, &PREFERENCES, &id, lock).await? {
        Some(row) => row.to_json(),
        None => json!({ "id": id, "version": 0, "address": address, "topics": null, "pending_since": null, "pending_topics": null }),
    })
}

fn opt_out_ask(address: &str) -> Value {
    json!({ "destination": { "email": address }, "channel": "email", "purpose": "marketing", "ai": false })
}

fn opted_out_at(decision: &Value) -> Option<String> {
    (s(decision, "refusal") == "withdrawn").then(|| s(decision, "since").to_owned())
}

async fn opted_out(ctx: &Ctx, address: &str) -> Result<Option<String>, Error> {
    Ok(opted_out_at(&consent(ctx, "consent.check", opt_out_ask(address)).await?))
}

fn asked_again(row: &Value) -> bool {
    !row.get("pending_since").is_none_or(Value::is_null)
}

fn kept_topics(row: &Value) -> Option<&Value> {
    row.get("topics").filter(|t| t.as_array().is_some_and(|t| !t.is_empty()))
}

async fn preferences_out(db: &Db, place: &Place, row: &Value, out: bool) -> Result<Value, Error> {
    let subscribed: Value = if out {
        json!([])
    } else if let Some(topics) = kept_topics(row) {
        topics.clone()
    } else {
        let known = rows(
            db,
            "SELECT DISTINCT topic FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND topic IS NOT NULL ORDER BY topic",
            params![place.sub_account_id.as_str(), place.account_id.as_str()],
        )
        .await?;
        json!(known.into_iter().map(|k| k.value("topic")).collect::<Vec<_>>())
    };
    Ok(json!({ "address": s(row, "address"), "subscribed": subscribed, "pendingConfirmation": asked_again(row) }))
}

async fn consent(ctx: &Ctx, tool: &str, ask: Value) -> Result<Value, Error> {
    match call_tool(ctx, tool, ask, None).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(pass_up(error)),
    }
}

async fn resubscribe(ctx: &Ctx, db: &Db, place: &Place, address: &str, token: &str) -> Result<(), Error> {
    let ask = json!({
        "kind": "consent",
        "destination": { "email": address },
        "channel": "email",
        "purpose": "marketing",
        "source": "web-form",
        "wording": words::words(place_language(db, place).await?, "server.email.confirmSubject", &[("business", &sub_account_name(db, place).await?)]),
        "evidence": { "pageUrl": link_url(&recipient_origin(place).await, "confirm", token) },
        "doubleOptIn": false,
    });
    consent(ctx, "consent.record", ask).await?;
    Ok(())
}

fn event(ctx: &Ctx, type_: &str, data: Value) {
    ctx.activity.event(BusinessEventInput::new(type_, json_object(&data)));
}

async fn unsubscribe(ctx: &Ctx, db: &Db, place: &Place, address: &str, email_id: Option<&str>, method: &str) -> Result<String, Error> {
    let now = iso_ms(ctx.now());
    let prefs = prefs_row(db, place, address, true).await?;
    let already = opted_out(ctx, address).await?;
    if !prefs.get("topics").is_none_or(Value::is_null) || asked_again(&prefs) {
        update_prefs(ctx, db, place, &prefs, "UPDATE email_preferences SET topics = NULL, pending_since = NULL, pending_topics = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", vec![]).await?;
    }
    if let Some(email_id) = email_id.filter(|_| already.is_none()) {
        db.query(
            "INSERT INTO email_events (sub_account_id, account_id, id, email_id, type, at) SELECT $1, $2, $3, $4, 'unsubscribed', $5 WHERE EXISTS (SELECT 1 FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $4)",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), new_id().as_str(), email_id, now.as_str()],
        )
        .await?;
    }
    consent(ctx, "consent.withdraw", json!({ "destination": { "email": address }, "kind": "opt-out", "channel": "email", "purpose": "marketing", "method": method })).await?;
    if let Some(at) = already {
        event(ctx, "email-unsubscribes.kept", json!({ "address": address }));
        return Ok(at);
    }
    let found = match email_id {
        None => None,
        Some(email_id) => one(db, "SELECT contact_id, message_id FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), email_id]).await?.map(|r| r.to_json()),
    };
    let contact_id = match found.as_ref().and_then(|f| f.get("contact_id")).and_then(Value::as_str) {
        Some(c) => Some(c.to_owned()),
        None => records_with(db, place, "contact", "email", address).await?.into_iter().next(),
    };
    event(
        ctx,
        "email.unsubscribed",
        json!({ "address": address, "emailId": email_id, "contactId": contact_id, "messageId": found.as_ref().and_then(|f| f.get("message_id")).cloned().unwrap_or(Value::Null), "method": method }),
    );
    Ok(now)
}

async fn unsubscribe_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let claims = claims_of(&ctx, &place, s(&input, "token"), &["unsubscribe", "preferences"])?;
    let address = claims.address.clone();
    let at = unsubscribe(&ctx, db, &place, &address, claims.email_id.as_deref(), "unsubscribe-link").await?;
    Ok(json!({ "address": address, "sendingBusiness": sub_account_name(db, &place).await?, "unsubscribedAt": at }))
}

async fn place_now(platform: &Platform, claims: &LinkClaims) -> Result<Place, Error> {
    let account_id = account_now(&platform.database, &claims.sub_account_id).await?.unwrap_or_else(|| claims.account_id.clone());
    Ok(Place { account_id, sub_account_id: claims.sub_account_id.clone() })
}

pub async fn at_its_business(platform: &Platform, request: LinkRequest, token: &str) -> LinkRequest {
    let Some(claims) = read_link(email().link_key(), token) else { return request };
    let host = async {
        let Some(brands) = brands(&platform.seams) else { return Ok(None) };
        brands.app_host(&place_now(platform, &claims).await?.account_id, Some(&claims.sub_account_id), true).await
    };
    match host.await {
        Ok(Some(host)) => LinkRequest { url: format!("https://{host}/") },
        Ok(None) => request,
        Err(error) => {
            madops_base::front::log::report_error("email.links", &error.to_string());
            request
        }
    }
}

pub async fn link_state(platform: &Platform, token: &str) -> Result<Value, String> {
    let now = platform.now();
    let claims = read_link(email().link_key(), token).filter(|c| matches!(c.purpose.as_str(), "unsubscribe" | "preferences")).ok_or_else(|| NOT_VALID.to_owned())?;
    if link_expiry(&claims.purpose, claims.at).is_some_and(|expiry| expiry <= now as f64) {
        return Err(NOT_VALID.to_owned());
    }
    let place = place_now(platform, &claims).await.map_err(|error| error.to_string())?;
    let tenant = TenantContext::new(&place.account_id, Some(place.sub_account_id.clone()), Principal::new(PrincipalKind::System, "email.links"), 1);
    let decision = platform.runtime().run("consent.dispatch.check", opt_out_ask(&claims.address), CallOptions::new(tenant, Surface::Rest)).await.into_result().ok();
    let out = decision.as_ref().and_then(opted_out_at).is_some();
    let (place, address) = (&place, claims.address.as_str());
    platform
        .database
        .system(|db| async move {
            let row = prefs_row(&db, place, address, false).await?;
            let mut read = preferences_out(&db, place, &row, out).await?;
            read["state"] = json!(if decision.is_none() { "stop-only" } else if out { "none" } else if kept_topics(&row).is_some() { "some" } else { "all" });
            read["sendingBusiness"] = json!(sub_account_name(&db, place).await?);
            read["language"] = json!(place_language(&db, place).await?);
            Ok::<Value, Error>(read)
        })
        .await
        .map_err(|error| error.to_string())
}

pub async fn stop_while_away(platform: &Platform, token: &str) -> bool {
    let Some(claims) = read_link(email().link_key(), token) else { return false };
    let Ok(place) = place_now(platform, &claims).await else { return false };
    let purged = platform.database.system(|db| async move { Ok::<_, Error>(one(&db, "SELECT 1 FROM sub_accounts s JOIN accounts a ON a.id = s.account_id WHERE s.id = $1 AND coalesce(s.purged_at, a.purged_at) IS NOT NULL", params![claims.sub_account_id.as_str()]).await?.is_some()) }).await;
    if purged.as_ref().is_ok_and(|purged| *purged) {
        return true;
    }
    let tenant = TenantContext::new(&place.account_id, Some(place.sub_account_id), Principal::new(PrincipalKind::Visitor, "page:email.links"), 1);
    platform.runtime().run("email.unsubscribe", json!({ "token": token }), CallOptions::new(tenant, Surface::Rest)).await.into_result().is_ok()
}

pub async fn link_language(platform: &Platform, token: &str) -> &'static str {
    let Some(claims) = read_link(email().link_key(), token) else { return "en" };
    let Ok(place) = place_now(platform, &claims).await else { return "en" };
    platform.database.system(move |db| async move { place_language(&db, &place).await }).await.unwrap_or("en")
}

async fn update_prefs(ctx: &Ctx, db: &Db, place: &Place, before: &Value, sql: &str, values: Vec<Param>) -> Result<Value, Error> {
    let mut all = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(s(before, "id"))];
    all.extend(values);
    db.query(sql, &all).await?;
    let after = load_row(db, place, &PREFERENCES, s(before, "id"), false).await?.ok_or_else(|| Error::other("the preferences went missing"))?.to_json();
    log_change_json(ctx, &PREFERENCES, Some(before), &after);
    Ok(after)
}

async fn update_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if input.get("contactId").is_some() {
        return Err(forbidden("Only the person can change their email preferences, from the link in their email. Undo an unsubscribe on the Contact", None).into());
    }
    let Some(token) = input.get("token").and_then(Value::as_str) else {
        return Err(invalid("token", "Open the preferences page from the link in an email").into());
    };
    let now = iso_ms(ctx.now());
    if input.get("confirm") == Some(&Value::Bool(true)) {
        let claims = claims_of(&ctx, &place, token, &["confirm"])?;
        let before = prefs_row(db, &place, &claims.address, true).await?;
        let stopped = opted_out(&ctx, &claims.address).await?;
        if stopped.as_deref().is_some_and(|at| !asked_again(&before) || at > iso_ms(claims.at as i64).as_str()) {
            return Err(invalid("token", EXPIRED).into());
        }
        if !asked_again(&before) {
            event(&ctx, "email-preferences.kept", json!({ "address": claims.address }));
            return preferences_out(db, &place, &before, false).await;
        }
        let after = update_prefs(&ctx, db, &place, &before, "UPDATE email_preferences SET topics = pending_topics, pending_since = NULL, pending_topics = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", vec![]).await?;
        resubscribe(&ctx, db, &place, &claims.address, token).await?;
        return preferences_out(db, &place, &after, false).await;
    }
    let claims = claims_of(&ctx, &place, token, &["preferences", "unsubscribe"])?;
    let address = claims.address.clone();
    let topics: Option<Vec<String>> = match input.get("subscribed") {
        None => return Err(invalid("subscribed", "Say which topics to keep, or \"all\" to subscribe again.").into()),
        Some(Value::String(all)) if all == "all" => None,
        Some(other) => {
            let mut out: Vec<String> = Vec::new();
            for t in other.as_array().into_iter().flatten().filter_map(Value::as_str) {
                let t = js::to_lower(js::trim(t));
                if !t.is_empty() && !out.contains(&t) {
                    out.push(t);
                }
            }
            out.sort_by(|a, b| js_cmp(a, b));
            Some(out)
        }
    };
    let out = opted_out(&ctx, &address).await?.is_some();
    if topics.as_ref().is_some_and(Vec::is_empty) {
        unsubscribe(&ctx, db, &place, &address, claims.email_id.as_deref(), "preferences").await?;
        return preferences_out(db, &place, &prefs_row(db, &place, &address, false).await?, true).await;
    }
    let topics_param = || topics.as_ref().map_or(Param::Null, |t| Param::array(t));
    let before = prefs_row(db, &place, &address, true).await?;
    if out {
        let after = update_prefs(
            &ctx,
            db,
            &place,
            &before,
            "UPDATE email_preferences SET pending_since = $4, pending_topics = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            vec![Param::from(now.as_str()), topics_param()],
        )
        .await?;
        confirmation_email(&ctx, db, &place, &address).await?;
        return preferences_out(db, &place, &after, true).await;
    }
    if same_value(before.get("topics").unwrap_or(&Value::Null), &json!(topics)) {
        event(&ctx, "email-preferences.kept", json!({ "address": address }));
        return preferences_out(db, &place, &before, false).await;
    }
    let after = update_prefs(&ctx, db, &place, &before, "UPDATE email_preferences SET topics = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", vec![topics_param()]).await?;
    preferences_out(db, &place, &after, false).await
}

async fn confirmation_email(ctx: &Ctx, db: &Db, place: &Place, address: &str) -> Result<(), Error> {
    let token = link_token(
        db,
        &LinkClaims { purpose: "confirm".into(), account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone(), address: address.to_owned(), email_id: None, at: ctx.now() as f64 },
    )
    .await?;
    let url = link_url(&recipient_origin(place).await, "confirm", &token);
    let business = sub_account_name(db, place).await?;
    let ready = ready_sender(db, place, None).await?;
    let from_name = sender_name(db, place, ready.as_ref().and_then(|r| r.str("display_name")).as_deref()).await?;
    let language = place_language(db, place).await?;
    let say = |key: &str| words::words(language, key, &[("business", &business)]);
    let subject = say("server.email.confirmSubject");
    let text = format!("{}\n{}", words::labelled(language, &say("server.email.confirm"), &url), say("server.account.resetNote"));
    let framed = frame_system_email(
        &SystemEmailInput { lang: Some(language.to_owned()), action: Some(SystemEmailAction { label: say("server.email.confirm"), url: url.clone(), quiet: false }), ..SystemEmailInput::default() },
        FramedEmail { subject: &subject, html: None, text: &text },
        SystemFrame { business: from_name.clone(), logo: None, colour: None, from: vec![business.clone()], links: vec![] },
    );
    let from = match ready.as_ref() {
        Some(r) => r.string("address"),
        None => email().neutral_from().await?,
    };
    insert_email(
        ctx,
        db,
        place,
        NewEmail {
            to: vec![address.to_owned()],
            from,
            from_name: Some(from_name),
            subject,
            html: Some(framed.html),
            text: Some(framed.text),
            purpose: "informational:preferences".into(),
            status: "queued".into(),
            via: "ours".into(),
            ..NewEmail::default()
        },
    )
    .await?;
    Ok(())
}

pub fn recipient_tools() -> Vec<Tool> {
    let visitor = |may_call: Vec<&'static str>| VisitorEntry {
        turnstile: false,
        token: Arc::new(link_of),
        host: false,
        portal_host: false,
        form_on: None,
        may_call,
        own_object: false,
        proves: None,
        allowed_hosts: None,
    };
    let unsubscribe_tool = record_tool(Tool {
        name: "email.unsubscribe",
        title: "Unsubscribe in one click",
        description: "The recipient's one-click unsubscribe (RFC 8058), with the token from the email's List-Unsubscribe link or footer. Stops this business's marketing email to the address, and records the withdrawal in the consent ledger. Other businesses are not affected.",
        input: z::object([("token", bearer_text(z::string().min(1)))]),
        output: z::object([("address", z::string()), ("sendingBusiness", z::string()), ("unsubscribedAt", z::bounded_instant())]),
        tables: vec!["email_preferences", "email_events"],
        action_class: ActionClass::Irreversible,
        principals: with_visitors(),
        visitor: Some(visitor(vec!["consent.check", "consent.withdraw"])),
        permission: Permission { module: "email", action: RoleAction::Create },
        examples: vec![json!({ "token": "not-a-real-token" })],
        handler: handler(unsubscribe_handler),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "email.preferences.update",
        title: "Change email preferences",
        description: "The recipient's preferences page, with the token from the email's footer: keep only some marketing topics, unsubscribe from all, or ask to subscribe again, which waits for confirmation from the person's own address (the confirmation link's token with confirm: true). Staff and agents naming a Contact are refused: only the person can subscribe again.",
        input: z::object([
            ("token", bearer_text(z::string().min(1)).optional()),
            ("contactId", z::uuid().optional()),
            ("subscribed", z::union(vec![z::literal(json!("all")), z::array(z::string())]).optional()),
            ("confirm", z::boolean().optional()),
        ]),
        output: preferences(),
        tables: vec!["email_preferences", "email_messages"],
        action_class: ActionClass::Irreversible,
        principals: with_visitors(),
        visitor: Some(visitor(vec!["consent.withdraw", "consent.check", "consent.record"])),
        permission: Permission { module: "email", action: RoleAction::Create },
        examples: vec![json!({ "token": "not-a-real-token", "subscribed": ["newsletters"] })],
        handler: handler(update_handler),
        ..Tool::default()
    });
    vec![unsubscribe_tool, update_tool]
}

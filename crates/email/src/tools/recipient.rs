// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, CallResult, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, js_cmp, same_value};
use madops_base::kit::signed::claims_part;
use madops_base::params;
use madops_base::record::kinds::records_with;
use madops_base::record::{PRINCIPALS, Place, db_of, derived_id, forbidden, invalid, json_object, one, place_of, record_tool, rows};
use madops_base::shared::email_layout::{SystemEmailAction, SystemEmailInput};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, PublicToken, RoleAction, Tool, VisitorEntry, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::common::{call_tool, pass_up, sender_name, sub_account_name};
use crate::objects::{PREFERENCES, SUPPRESSION, load_row, log_change_json};
use crate::providers::email;
use crate::schemas::preferences;
use crate::system_email::{FramedEmail, SystemFrame, frame_system_email};
use crate::tokens::{LINK_TOKEN_KIND, LinkClaims, link_expiry, link_url, read_link};
use crate::tools::domains::{can_send, default_sender, live_domain};
use crate::tools::sending::{NewEmail, insert_email, link_token, recipient_origin};

const EXPIRED: &str = "This confirmation link has expired. Ask again from the preferences link in an email.";
const NOT_VALID: &str = "This link is not valid. Open it again from the email.";

fn with_visitors() -> Vec<PrincipalKind> {
    let mut out = PRINCIPALS.to_vec();
    out.push(PrincipalKind::Visitor);
    out
}

fn link_of(input: &Value) -> Option<PublicToken> {
    let token = input.get("token").and_then(Value::as_str)?;
    Some(PublicToken { kind: LINK_TOKEN_KIND.into(), value: claims_part(token).to_owned() })
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn claims_of(ctx: &Ctx, place: &Place, token: &str, purposes: &[&str]) -> Result<LinkClaims, Error> {
    let claims = read_link(email().link_key(), token).filter(|c| purposes.contains(&c.purpose.as_str()) && c.account_id == place.account_id && c.sub_account_id == place.sub_account_id);
    let Some(claims) = claims else { return Err(invalid("token", NOT_VALID).into()) };
    if link_expiry(&claims.purpose, claims.at).is_some_and(|expiry| expiry <= ctx.now() as f64) {
        return Err(invalid("token", EXPIRED).into());
    }
    Ok(claims)
}

async fn prefs_row(db: &Db, place: &Place, address: &str, lock: bool) -> Result<Value, Error> {
    let id = derived_id(&["email-preferences", &place.account_id, &place.sub_account_id, address]);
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

async fn active_unsubscribe(db: &Db, place: &Place, address: &str) -> Result<Option<Value>, Error> {
    Ok(one(
        db,
        "SELECT * FROM email_suppressions WHERE sub_account_id = $1 AND account_id = $2 AND address = $3 AND reason = 'unsubscribe' AND cleared_at IS NULL ORDER BY at DESC LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), address],
    )
    .await?
    .map(|r| r.to_json()))
}

async fn preferences_out(db: &Db, place: &Place, row: &Value) -> Result<Value, Error> {
    let address = s(row, "address");
    let subscribed: Value = if active_unsubscribe(db, place, address).await?.is_some() {
        json!([])
    } else if let Some(topics) = row.get("topics").filter(|t| !t.is_null()) {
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
    Ok(json!({ "address": address, "subscribed": subscribed, "pendingConfirmation": !row.get("pending_since").is_none_or(Value::is_null) }))
}

async fn withdraw(ctx: &Ctx, address: &str, method: &str) -> Result<(), Error> {
    if !email().consent() {
        return Ok(());
    }
    let ask = json!({ "destination": { "email": address }, "kind": "opt-out", "channel": "email", "purpose": "marketing", "method": method });
    if let CallResult::Err(error) = call_tool(ctx, "consent.withdraw", ask, None).await? {
        if error.code != ErrorCode::UnknownTool {
            return Err(pass_up(error));
        }
    }
    Ok(())
}

async fn resubscribe(ctx: &Ctx, db: &Db, place: &Place, address: &str, token: &str) -> Result<(), Error> {
    if !email().consent() {
        return Ok(());
    }
    let ask = json!({
        "kind": "consent",
        "destination": { "email": address },
        "channel": "email",
        "purpose": "marketing",
        "source": "web-form",
        "wording": format!("Confirm you want email from {} again", sub_account_name(db, place).await?),
        "evidence": { "pageUrl": link_url(&recipient_origin(place).await, "confirm", token) },
        "doubleOptIn": false,
    });
    if let CallResult::Err(error) = call_tool(ctx, "consent.record", ask, None).await? {
        if error.code != ErrorCode::UnknownTool {
            return Err(pass_up(error));
        }
    }
    Ok(())
}

fn event(ctx: &Ctx, type_: &str, data: Value) {
    ctx.activity.event(BusinessEventInput::new(type_, json_object(&data)));
}

async fn unsubscribe(ctx: &Ctx, db: &Db, place: &Place, address: &str, email_id: Option<&str>, method: &str) -> Result<String, Error> {
    let now = iso_ms(ctx.now());
    let id = new_id();
    db.query(
        "INSERT INTO email_suppressions (sub_account_id, account_id, id, address, scope, reason, email_id, at) VALUES ($1, $2, $3, $4, 'sending-business', 'unsubscribe', $5, $6)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(address),
            Param::from(email_id.map(str::to_owned)),
            Param::from(now.as_str()),
        ],
    )
    .await?;
    if let Some(made) = load_row(db, place, &SUPPRESSION, &id, false).await? {
        log_change_json(ctx, &SUPPRESSION, None, &made.to_json());
    }
    let prefs = prefs_row(db, place, address, true).await?;
    let topics = prefs.get("topics").and_then(Value::as_array);
    if topics.is_none_or(|t| !t.is_empty()) || !prefs.get("pending_since").is_none_or(Value::is_null) {
        db.query(
            "UPDATE email_preferences SET topics = $4, pending_since = NULL, pending_topics = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(s(&prefs, "id")), Param::array::<String>(&[])],
        )
        .await?;
        if let Some(after) = load_row(db, place, &PREFERENCES, s(&prefs, "id"), false).await? {
            log_change_json(ctx, &PREFERENCES, Some(&prefs), &after.to_json());
        }
    }
    if let Some(email_id) = email_id {
        db.query(
            "INSERT INTO email_events (sub_account_id, account_id, id, email_id, type, at) SELECT $1, $2, $3, $4, 'unsubscribed', $5 WHERE EXISTS (SELECT 1 FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND id = $4)",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), new_id().as_str(), email_id, now.as_str()],
        )
        .await?;
    }
    withdraw(ctx, address, method).await?;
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
        json!({ "address": address, "emailId": email_id, "contactId": contact_id, "messageId": found.as_ref().and_then(|f| f.get("message_id")).cloned().unwrap_or(Value::Null), "method": method, "suppressionId": id }),
    );
    Ok(now)
}

async fn unsubscribe_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let claims = claims_of(&ctx, &place, s(&input, "token"), &["unsubscribe", "preferences"])?;
    let address = claims.address.clone();
    let at = match active_unsubscribe(db, &place, &address).await? {
        Some(existing) => {
            event(&ctx, "email-unsubscribes.kept", json!({ "address": address }));
            s(&existing, "at").to_owned()
        }
        None => unsubscribe(&ctx, db, &place, &address, claims.email_id.as_deref(), "unsubscribe-link").await?,
    };
    Ok(json!({ "address": address, "sendingBusiness": sub_account_name(db, &place).await?, "unsubscribedAt": at }))
}

pub async fn link_state(db: &Db, token: &str, now: i64) -> Result<Value, String> {
    let claims = read_link(email().link_key(), token).filter(|c| matches!(c.purpose.as_str(), "unsubscribe" | "preferences")).ok_or_else(|| NOT_VALID.to_owned())?;
    if link_expiry(&claims.purpose, claims.at).is_some_and(|expiry| expiry <= now as f64) {
        return Err(NOT_VALID.to_owned());
    }
    let place = Place { account_id: claims.account_id.clone(), sub_account_id: claims.sub_account_id.clone() };
    let read = async {
        let row = prefs_row(db, &place, &claims.address, false).await?;
        let mut out = preferences_out(db, &place, &row).await?;
        let state = if active_unsubscribe(db, &place, &claims.address).await?.is_some() {
            "none"
        } else if row.get("topics").is_some_and(|t| !t.is_null()) {
            "some"
        } else {
            "all"
        };
        out["state"] = json!(state);
        out["sendingBusiness"] = json!(sub_account_name(db, &place).await?);
        Ok::<Value, Error>(out)
    };
    read.await.map_err(|error| error.to_string())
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
        return Err(forbidden("Only the person can change their email preferences or subscribe again, from the link in their email", None).into());
    }
    let Some(token) = input.get("token").and_then(Value::as_str) else {
        return Err(invalid("token", "Open the preferences page from the link in an email").into());
    };
    let now = iso_ms(ctx.now());
    if input.get("confirm") == Some(&Value::Bool(true)) {
        let claims = claims_of(&ctx, &place, token, &["confirm"])?;
        let before = prefs_row(db, &place, &claims.address, true).await?;
        if before.get("pending_since").is_none_or(Value::is_null) {
            event(&ctx, "email-preferences.kept", json!({ "address": claims.address }));
            return preferences_out(db, &place, &before).await;
        }
        let suppressions = rows(
            db,
            "SELECT * FROM email_suppressions WHERE sub_account_id = $1 AND account_id = $2 AND address = $3 AND reason = 'unsubscribe' AND cleared_at IS NULL FOR UPDATE",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), claims.address.as_str()],
        )
        .await?;
        for row in suppressions {
            let row = row.to_json();
            db.query(
                "UPDATE email_suppressions SET cleared_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&row, "id"), now.as_str()],
            )
            .await?;
            if let Some(after) = load_row(db, &place, &SUPPRESSION, s(&row, "id"), false).await? {
                log_change_json(&ctx, &SUPPRESSION, Some(&row), &after.to_json());
            }
        }
        let after = update_prefs(&ctx, db, &place, &before, "UPDATE email_preferences SET topics = pending_topics, pending_since = NULL, pending_topics = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", vec![]).await?;
        resubscribe(&ctx, db, &place, &claims.address, token).await?;
        return preferences_out(db, &place, &after).await;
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
    if topics.as_ref().is_some_and(Vec::is_empty) {
        if active_unsubscribe(db, &place, &address).await?.is_some() {
            event(&ctx, "email-preferences.kept", json!({ "address": address }));
        } else {
            unsubscribe(&ctx, db, &place, &address, claims.email_id.as_deref(), "preferences").await?;
        }
        return preferences_out(db, &place, &prefs_row(db, &place, &address, false).await?).await;
    }
    let topics_param = || topics.as_ref().map_or(Param::Null, |t| Param::array(t));
    let before = prefs_row(db, &place, &address, true).await?;
    if active_unsubscribe(db, &place, &address).await?.is_some() {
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
        return preferences_out(db, &place, &after).await;
    }
    if same_value(before.get("topics").unwrap_or(&Value::Null), &json!(topics)) {
        event(&ctx, "email-preferences.kept", json!({ "address": address }));
        return preferences_out(db, &place, &before).await;
    }
    let after = update_prefs(&ctx, db, &place, &before, "UPDATE email_preferences SET topics = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", vec![topics_param()]).await?;
    preferences_out(db, &place, &after).await
}

async fn confirmation_email(ctx: &Ctx, db: &Db, place: &Place, address: &str) -> Result<(), Error> {
    let token = link_token(
        db,
        &LinkClaims { purpose: "confirm".into(), account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone(), address: address.to_owned(), email_id: None, at: ctx.now() as f64 },
    )
    .await?;
    let url = link_url(&recipient_origin(place).await, "confirm", &token);
    let business = sub_account_name(db, place).await?;
    let sender = default_sender(db, place, None).await?;
    let ready = match sender {
        Some(sender) => {
            let domain = live_domain(db, place, &sender.string("domain_id"), false).await?;
            can_send(domain.as_ref()).then_some(sender)
        }
        None => None,
    };
    let from_name = sender_name(db, place, ready.as_ref().and_then(|r| r.str("display_name")).as_deref()).await?;
    let subject = format!("Confirm you want email from {business} again");
    let text = format!("Confirm: {url}\nIf you did not ask for this, ignore this email.");
    let framed = frame_system_email(
        &SystemEmailInput { action: Some(SystemEmailAction { label: "Confirm".into(), url: url.clone(), quiet: false }), ..SystemEmailInput::default() },
        FramedEmail { subject: &subject, html: None, text: &text },
        SystemFrame { business: from_name.clone(), colour: None, from: vec![business.clone()], links: vec![] },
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
        input: z::object([("token", z::string().min(1))]),
        output: z::object([("address", z::string()), ("sendingBusiness", z::string()), ("unsubscribedAt", z::bounded_instant())]),
        tables: vec!["email_suppressions", "email_preferences", "email_events"],
        action_class: ActionClass::Irreversible,
        principals: with_visitors(),
        visitor: Some(visitor(vec!["consent.withdraw"])),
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
            ("token", z::string().min(1).optional()),
            ("contactId", z::uuid().optional()),
            ("subscribed", z::union(vec![z::literal(json!("all")), z::array(z::string())]).optional()),
            ("confirm", z::boolean().optional()),
        ]),
        output: preferences(),
        tables: vec!["email_suppressions", "email_preferences", "email_messages"],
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

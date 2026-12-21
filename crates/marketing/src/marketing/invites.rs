// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::attention::app_link;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, acting_user, db_of, forbidden, invalid, not_found, place_of, record_tool, user_in_sub_account};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler};
use madops_base::typed_secrets::not_a_guess;
use madops_base::z;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::marketing::accounts::{connect_accounts, place_json, sign_in_link};
use crate::marketing::common::{account_out, instant, networks_of, social_account};
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, log_change, obj, principal_of, row_of, rows_of, text};

pub static INVITE: ObjectKind = ObjectKind::new(
    "social-account-invite",
    "social_account_invites",
    &["email", "status", "expires_at", "requested_by", "requested_by_user", "requester_name", "email_status", "email_detail"],
    Remove::Values(r#"{"status":"revoked"}"#),
);

pub const INVITE_TOKEN: &str = "marketing.social-invite";
const INVITE_SECRET: &str = "marketing.social-invite-link";
const SEND: &str = "email.send";
const INVITE_DAYS: i64 = 7;
const EXPIRED_GRACE_DAYS: i64 = 30;
const DAY: i64 = 86_400_000;

fn sha256(value: &str) -> String {
    Sha256::digest(value.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn invite_out(db: &Db, place: &Place, row: &Row, now: i64) -> Result<Value, Error> {
    let mut params = place_params(place);
    params.push(Param::from(id_of(row).as_str()));
    let accounts = rows_of(&db.query("SELECT id FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND invite_id = $3 ORDER BY connected_at, id", &params).await?);
    let expires_at = iso_or_null(field(row, "expires_at")).unwrap_or_else(|| madops_base::json::iso_ms(0));
    let expired = madops_base::js::date_parse(&expires_at).is_some_and(|t| t <= now);
    let opt = |column: &str| match field(row, column) {
        Value::Null => Value::Null,
        v => v.clone(),
    };
    Ok(json!({
        "id": id_of(row),
        "email": text(field(row, "email")),
        "status": if field(row, "status").as_str() == Some("revoked") { "revoked" } else { "active" },
        "expired": expired,
        "expiresAt": expires_at,
        "requestedBy": text(field(row, "requested_by")),
        "requesterName": text(field(row, "requester_name")),
        "emailStatus": opt("email_status"),
        "emailDetail": opt("email_detail"),
        "accountIds": accounts.iter().map(id_of).collect::<Vec<_>>(),
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
    }))
}

async fn invite_url(ctx: &Ctx, token: &str) -> Result<String, Error> {
    let host = match ctx.tools().call("brands.theme.get", json!({})).await? {
        CallResult::Ok { data, .. } => data.get("appHost").cloned().unwrap_or(Value::Null),
        CallResult::Err(_) => Value::Null,
    };
    let host = match host {
        Value::String(h) if !h.is_empty() => h,
        _ => "connect.invalid".to_owned(),
    };
    app_link(&host, &format!("/social-invite/{token}"))
}

async fn invite_by_token(db: &Db, place: &Place, token: &str, now: i64, lock: bool) -> Result<Row, Error> {
    let mut params = place_params(place);
    params.push(Param::from(sha256(token).as_str()));
    let sql = format!("SELECT * FROM social_account_invites WHERE sub_account_id = $1 AND account_id = $2 AND link_sha256 = $3 {}", if lock { "FOR UPDATE" } else { "" });
    let row = db.query(&sql, &params).await?.first().map(row_of);
    let Some(row) = row.filter(|r| field(r, "status").as_str() == Some("active")) else { return Err(not_found().into()) };
    let end = field(&row, "expires_at").as_str().and_then(madops_base::js::date_parse).unwrap_or(0);
    if end <= now {
        let day: String = madops_base::json::iso_ms(end).chars().take(10).collect();
        return Err(forbidden(format!("This invite expired on {day}. Ask whoever sent it for a new one."), None).into());
    }
    Ok(row)
}

fn invite_visitor() -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|input: &Value| Some(PublicToken { kind: INVITE_TOKEN.into(), value: text(input.get("invite").unwrap_or(&Value::Null)) })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

async fn invites_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let email = madops_base::z::js_trim(&text(&input["email"])).to_lowercase();
    let mut params = place_params(&place);
    params.push(Param::from(email.as_str()));
    params.push(Param::from(madops_base::json::iso_ms(now).as_str()));
    let live = db
        .query(
            "SELECT * FROM social_account_invites WHERE sub_account_id = $1 AND account_id = $2 AND lower(email) = $3 AND status = 'active' AND expires_at > $4
         ORDER BY created_at DESC LIMIT 1 FOR UPDATE",
            &params,
        )
        .await?
        .first()
        .map(row_of);
    if let Some(live) = &live
        && let Some(token) = secrets::get(db, &text(field(live, "link_secret_id")), INVITE_SECRET).await?
    {
        let invite = invite_out(db, &place, live, now).await?;
        let url = invite_url(&ctx, &token).await?;
        return Ok(kept(&ctx, json!({ "invite": invite, "url": url })));
    }
    let user_id = acting_user(&ctx.tenant);
    let requester = match &user_id {
        None => String::new(),
        Some(id) => user_in_sub_account(db, &place, id).await?.name,
    };
    let token = add_public_token(db, &NewPublicToken { kind: INVITE_TOKEN.into(), value: None, expires_at: Some(now + (INVITE_DAYS + EXPIRED_GRACE_DAYS) * DAY), uuid: false }).await?;
    let url = invite_url(&ctx, &token).await?;
    let who = if requester.is_empty() { "We".to_owned() } else { requester.clone() };
    let mut lines = Vec::new();
    if let Some(message) = input.get("message").and_then(Value::as_str)
        && !madops_base::z::js_trim(message).is_empty()
    {
        lines.extend([madops_base::z::js_trim(message).to_owned(), String::new()]);
    }
    lines.extend([format!("Connect your accounts: {url}"), String::new(), format!("The link works for {INVITE_DAYS} days.")]);
    let subject = format!("{} your social accounts", if who == "We" { "Connect".to_owned() } else { format!("{who} asks you to connect") });
    let sent = ctx
        .tools()
        .call(
            SEND,
            json!({
                "to": email,
                "subject": subject,
                "text": lines.join("\n"),
                "purpose": "informational:social-invite",
                "system": { "action": { "label": "Connect your accounts", "url": url } },
            }),
        )
        .await?;
    let (record, failed) = match &sent {
        CallResult::Ok { data, .. } => (Some(data.clone()), None),
        CallResult::Err(error) => {
            if matches!(error.code, ErrorCode::ApprovalRequired | ErrorCode::Forbidden) {
                return Err(error.clone().into());
            }
            (None, Some(error.message.clone()))
        }
    };
    let secret_id = secrets::put(db, PutSecret { purpose: INVITE_SECRET.into(), value: token.clone(), sub_account_id: None }).await?;
    let (email_status, email_detail) = match &record {
        Some(r) => (
            json!(madops_base::z::value_string(r.get("status").unwrap_or(&Value::Null))),
            match r.get("statusDetail") {
                Some(Value::String(s)) => json!(s),
                _ => Value::Null,
            },
        ),
        None => (json!("not-sent"), failed.map_or(Value::Null, Value::String)),
    };
    let row = insert_row(
        db,
        &place,
        &INVITE,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("email", json!(email)),
            ("link_sha256", json!(sha256(&token))),
            ("link_secret_id", json!(secret_id)),
            ("status", json!("active")),
            ("expires_at", json!(madops_base::json::iso_ms(now + INVITE_DAYS * DAY))),
            ("requested_by", json!(principal_of(&ctx))),
            ("requested_by_user", user_id.map_or(Value::Null, Value::String)),
            ("requester_name", json!(requester)),
            ("email_status", email_status),
            ("email_detail", email_detail),
        ]),
    )
    .await?;
    log_change(&ctx, &INVITE, None, &row);
    ctx.activity.event(BusinessEventInput::new("marketing.social-invite.sent", obj(vec![("inviteId", json!(id_of(&row)))])));
    let invite = invite_out(db, &place, &row, now).await?;
    Ok(json!({ "invite": invite, "url": url }))
}

async fn invites_revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut params = place_params(&place);
    params.push(Param::from(text(&input["id"]).as_str()));
    let Some(before) = db.query("SELECT * FROM social_account_invites WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &params).await?.first().map(row_of) else {
        return Err(not_found().into());
    };
    let (row, changed) = change_row(&ctx, db, &place, &INVITE, &before, &obj(vec![("status", json!("revoked"))]), false).await?;
    if changed {
        ctx.activity.event(BusinessEventInput::new("marketing.social-invite.revoked", obj(vec![("inviteId", json!(id_of(&row)))])));
    }
    let out = invite_out(db, &place, &row, ctx.now()).await?;
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn invites_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows_of(&db.query("SELECT * FROM social_account_invites WHERE sub_account_id = $1 AND account_id = $2 ORDER BY created_at DESC, id LIMIT 200", &place_params(&place)).await?);
    let mut out = Vec::new();
    for row in &found {
        out.push(invite_out(db, &place, row, ctx.now()).await?);
    }
    Ok(json!({ "invites": out }))
}

async fn invites_open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let invite = invite_by_token(db, &place, &text(&input["invite"]), ctx.now(), false).await?;
    let mut params = place_params(&place);
    params.push(Param::from(id_of(&invite).as_str()));
    let accounts = rows_of(&db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND invite_id = $3 ORDER BY connected_at, id", &params).await?);
    let signer = place_json(&place);
    let mut networks = Vec::new();
    for n in nets.all().await? {
        let url = sign_in_link(db, &signer, &n).await?;
        networks.push(json!({ "name": n.name(), "label": n.label(), "kind": n.fact("kind"), "signInUrl": url }));
    }
    let mut out_accounts = Vec::new();
    for a in &accounts {
        out_accounts.push(account_out(&nets, a).await?);
    }
    Ok(json!({
        "requesterName": text(field(&invite, "requester_name")),
        "email": text(field(&invite, "email")),
        "expiresAt": iso_or_null(field(&invite, "expires_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "networks": networks,
        "comingSoon": nets.coming_soon().await?,
        "accounts": out_accounts,
    }))
}

async fn invites_connect(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let network_name = text(&input["network"]);
    let invite = invite_by_token(db_of(&ctx)?, &place, &text(&input["invite"]), ctx.now(), true).await?;
    if let Some(closed) = nets.unavailable(&network_name).await? {
        return Err(invalid("network", closed).into());
    }
    let Some(network) = nets.get(&network_name).await? else { return Err(not_found().into()) };
    let signer = place_json(&place);
    let Some(code) = input.get("code").and_then(Value::as_str) else {
        let url = sign_in_link(db_of(&ctx)?, &signer, &network).await?;
        return Ok(kept(&ctx, json!({ "accounts": [], "signInUrl": url })));
    };
    let invite_id = id_of(&invite);
    let accounts = connect_accounts(&ctx, &place, &signer, &nets, &network.name(), code, None, Some(&invite_id), input.get("state").and_then(Value::as_str)).await?;
    let mut data = obj(vec![("inviteId", json!(invite_id)), ("accountIds", json!(accounts.iter().map(|a| a["id"].clone()).collect::<Vec<_>>()))]);
    if let Value::String(requester) = field(&invite, "requested_by_user") {
        let names: Vec<String> = accounts.iter().map(|a| text(&a["name"])).collect();
        data.insert(
            "notify".into(),
            json!({
                "userIds": [requester],
                "kind": "record.changed",
                "title": format!("{} connected {}", text(field(&invite, "email")), names.join(", ")),
                "body": format!("Connected through your invite on {}.", network.label()),
                "recordId": accounts.first().map_or(Value::Null, |a| a["id"].clone()),
            }),
        );
    }
    ctx.activity.event(BusinessEventInput::new("marketing.social-invite.used", data));
    Ok(json!({ "accounts": accounts, "signInUrl": null }))
}

pub fn invite_tools() -> Vec<Tool> {
    vec![
        // social-accounts.invites.create
        record_tool(Tool {
            name: "social-accounts.invites.create",
            title: "Invite a client to connect its social accounts",
            description: "Emails the client (by their email) a secure link to connect its own social accounts to this Sub-account through each network's sign-in, with no sign-in to the app and no password shared. The link works for 7 days, only to connect accounts, and names you; each account connected through it appears here and you get a Notification. The answer's url is the link; asking again for the same email while its invite works answers the same invite and sends nothing. Under a Send limit, an agent's invite to an address outside it waits for a person.",
            input: z::object([("email", z::email().max(320)), ("message", z::string().max(2000).optional().describe("A note to the client, added to the email."))]),
            output: z::object([("invite", z::object([("id", ID.clone()), ("email", z::string()), ("status", z::enumeration(&["active", "revoked"])), ("expired", z::boolean()), ("expiresAt", instant()), ("requestedBy", z::string()), ("requesterName", z::string()), ("emailStatus", z::string().nullable()), ("emailDetail", z::string().nullable()), ("accountIds", z::array(ID.clone())), ("createdAt", instant())])), ("url", z::string())]),
            tables: vec!["social_account_invites"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The email went; revoke the invite with social-accounts.invites.revoke."),
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An invite lets one client connect accounts to one Sub-account.") },
            examples: vec![json!({ "email": "owner@acme.example" })],
            includes: vec!["email.send", "brands.theme.get"],
            handler: handler(invites_create),
            ..Tool::default()
        }),
        // social-accounts.invites.revoke
        record_tool(Tool {
            name: "social-accounts.invites.revoke",
            title: "Revoke an invite to connect social accounts",
            description: "Revokes an invite: its link stops working at once, and a restore from backup never makes it work again. Accounts already connected through it stay. Undo makes it work again until its end.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("email", z::string()), ("status", z::enumeration(&["active", "revoked"])), ("expired", z::boolean()), ("expiresAt", instant()), ("requestedBy", z::string()), ("requesterName", z::string()), ("emailStatus", z::string().nullable()), ("emailDetail", z::string().nullable()), ("accountIds", z::array(ID.clone())), ("createdAt", instant())]),
            tables: vec!["social_account_invites"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An invite lets one client connect accounts to one Sub-account.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            ends_access: Some(("journaled", "marketing.social-invite.revoked")),
            handler: handler(invites_revoke),
            ..Tool::default()
        }),
        // social-accounts.invites.list
        record_tool(Tool {
            name: "social-accounts.invites.list",
            title: "List invites to connect social accounts",
            description: "The Sub-account's invites, newest first: each one's email, who asked, whether it still works, what its email became and the accounts connected through it.",
            input: z::object([]),
            output: z::object([("invites", z::array(z::object([("id", ID.clone()), ("email", z::string()), ("status", z::enumeration(&["active", "revoked"])), ("expired", z::boolean()), ("expiresAt", instant()), ("requestedBy", z::string()), ("requesterName", z::string()), ("emailStatus", z::string().nullable()), ("emailDetail", z::string().nullable()), ("accountIds", z::array(ID.clone())), ("createdAt", instant())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An invite lets one client connect accounts to one Sub-account.") },
            examples: vec![json!({  })],
            handler: handler(invites_list),
            ..Tool::default()
        }),
        // social-accounts.invites.open
        record_tool(Tool {
            name: "social-accounts.invites.open",
            title: "Open an invite to connect social accounts",
            description: "What a client's invite link opens, with no sign-in: who asked, the networks they can connect through each one's own sign-in, those coming soon (not available yet), the accounts already connected through it, and until when it works. An expired or revoked invite is refused.",
            input: z::object([("invite", z::string().min(22).max(512))]),
            output: z::object([("requesterName", z::string()), ("email", z::string()), ("expiresAt", instant()), ("networks", z::array(z::object([("name", z::string()), ("label", z::string()), ("kind", z::string()), ("signInUrl", z::string())]))), ("comingSoon", z::array(z::object([("name", z::string()), ("label", z::string()), ("kind", z::string())]))), ("accounts", z::array(social_account()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An invite lets one client connect accounts to one Sub-account.") },
            examples: vec![json!({ "invite": "si-0123456789abcdefghijklmnop" })],
            visitor: Some(invite_visitor()),
            handler: handler(invites_open),
            ..Tool::default()
        }),
        // social-accounts.invites.connect
        record_tool(Tool {
            name: "social-accounts.invites.connect",
            title: "Connect social accounts through an invite",
            description: "What the client's sign-in through an invite does: without code it answers the network's sign-in link; with the code the sign-in handed back it connects the accounts the client chose (which must grant posting) to the invite's Sub-account, naming the invite, and the requester gets a Notification. Only while the invite works.",
            input: z::object([("invite", z::string().min(22).max(512)), ("network", z::string().min(1).max(63)), ("code", not_a_guess(z::string().min(1).max(4000)).optional()), ("state", z::string().min(1).max(2000).optional().describe("The state the network's sign-in handed back with the code, for a network whose link carries one."))]),
            output: z::object([("accounts", z::array(social_account())), ("signInUrl", z::string().nullable())]),
            tables: vec!["social_accounts", "campaign_targets"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("An Admin disconnects an account with social-accounts.disconnect."),
            principals: vec![PrincipalKind::Visitor],
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An invite lets one client connect accounts to one Sub-account.") },
            examples: vec![json!({ "invite": "si-0123456789abcdefghijklmnop", "network": "fake-social", "code": "social-code" })],
            visitor: Some(invite_visitor()),
            handler: handler(invites_connect),
            ..Tool::default()
        }),
    ]
}

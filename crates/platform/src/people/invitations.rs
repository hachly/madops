// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::identity::crypto::random_b64url;
use madops_base::identity::{APP_HOST_ORDER, PasswordService, SignInError, password_too_long};
use madops_base::kit::{app_link, bearer_text, not_a_guess, not_by_a_person, read_claims, sign_claims, uuidv7};
use madops_base::record::{PLAN_ROOM_CHECK, PLAN_SEAT_ADD, Place, RoomKind, STAFF_SEAT_PRICE, acting_user, business_name, call_reach_of, db_of, forbidden, invalid, not_found, one, plan_room, plan_seat_add};
use madops_base::roles::{INVITATION_REACHED, widening_reason};
use madops_base::shared::js::iso_string;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, Permission, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, ToolScope, UndoRule, VisitorEntry, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::common::{INVITATION, beyond, invitation_out, invitation_schema, invitation_seen, invitation_status, invitations_seen, lock_user_version, log_user, reach_of, reach_schema, require_invitation_in_reach, role_ref_of, role_ref_schema, same_hash, usable_role, version_of};
use super::operators::{operator_key, operator_key_invitation};
use super::staff::named;
use crate::sign_in::{EMAIL_CONFIRM_REQUESTED, EMAIL_UNCONFIRMED, EMAIL_UNCONFIRMED_KIND, PASSWORD_JUST_CHOSEN, PASSWORD_UNCHOSEN, given_by_copy, passkey_challenge_address};
use crate::store::{FindOptions, NewObject, PlatformObject, accept_invitation, accept_owner_invitation, check_invitation, create, find, find_here, invitation_error, list, log_saved, save};
use crate::util::{COPIED_LINK, EXAMPLE_ID, INVITATION_LINK, db_now, defaults, hash, id, instant, js_trim, migrator, platform_of, platform_tool, request_host, require_user, role_here};
use crate::util::event;

pub fn passwords_of(ctx: &Ctx) -> Option<Arc<dyn PasswordService>> {
    ctx.services.seams().find::<dyn PasswordService>()
}

pub fn link_secret(key: &[u8; 32], id: &str) -> String {
    hash(&sign_claims(key, &json!({ "k": "invitation-secret", "i": id })))
}

pub async fn keep_link(db: &Db, account_id: &str, id: &str, secret: &str) -> Result<(), Error> {
    db.execute(
        "UPDATE platform_objects SET data = data || jsonb_build_object('linkHash', $3::text)
          WHERE account_id = $1 AND id = $2 AND kind = 'invitation' AND deleted_at IS NULL AND data->>'status' = 'waiting'",
        &[Param::from(account_id), Param::from(id), Param::from(hash(secret))],
    )
    .await?;
    Ok(())
}

pub async fn link_host(db: &Db, account_id: &str, brand_id: &str, given: Option<&str>) -> Result<Option<String>, Error> {
    let hosts = db
        .query(
            &format!(
                "SELECT h.host, h.removed_at IS NULL AS live FROM identity.hosts h WHERE h.account_id = $1 AND h.brand_id = $2 AND h.kind = 'app'
        ORDER BY (h.removed_at IS NULL) DESC, h.host = $3 DESC, {APP_HOST_ORDER} LIMIT 1"
            ),
            &[Param::from(account_id), Param::from(brand_id), Param::from(given.unwrap_or(""))],
        )
        .await?;
    Ok(match hosts.first() {
        Some(recorded) if recorded.bool("live") == Some(true) => Some(recorded.string("host")),
        Some(_) => None,
        None => given.map(str::to_owned),
    })
}

async fn held(m: &Db, account_id: &str, id: &str, copier: Option<&str>) -> Result<bool, Error> {
    let row = one(
        m,
        "SELECT platform_invitation_held(o) OR ($3::uuid IS NOT NULL AND permissions.user_may_not_give(o.account_id, $3::uuid, o.sub_account_id, o.data->'role', o.data->'reach') IS NOT NULL) AS held
           FROM platform_objects o WHERE o.account_id = $1 AND o.id = $2",
        &[Param::from(account_id), Param::from(id), Param::from(copier)],
    )
    .await?;
    Ok(row.is_none_or(|row| row.value("held") != json!(false)))
}

fn internal(message: &str) -> Error {
    ToolError::new(ErrorCode::Internal, message).into()
}

pub fn link_key(ctx: &Ctx) -> Result<Option<[u8; 32]>, Error> {
    Ok(platform_of(ctx)?.key("tool-links").ok())
}

pub fn is_email(email: &str) -> bool {
    z::email().parse(&json!(email)).is_ok()
}

pub fn lowered_email(given: &str) -> String {
    js_trim(given).to_lowercase()
}

fn host_visitor(form_on: Option<&'static str>) -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|_| None),
        host: true,
        portal_host: false,
        form_on,
        may_call: vec![],
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

fn password_schema() -> z::Schema {
    not_a_guess(z::string().min(8).message("A password has at least 8 characters.").max(200))
}

async fn refuse_user(ctx: &Ctx, email: &str) -> Result<Option<String>, Error> {
    let db = db_of(ctx)?;
    let Some(is) = one(db, "SELECT platform_invited_user_here($1) AS v", &[Param::from(email)]).await?.and_then(|row| row.str("v")) else { return Ok(None) };
    if is == "here" {
        return Ok(Some(format!("{email} already works here.")));
    }
    let sees_all = match acting_user(&ctx.tenant) {
        None => ctx.tenant.principal.kind == PrincipalKind::Workflow && ctx.tenant.principal.id.starts_with("client-plan:"),
        Some(me) => one(db, "SELECT 1 FROM users WHERE account_id = tenancy.account_id() AND id = $1::uuid AND reach = 'all'", &[Param::from(me)]).await?.is_some(),
    };
    let agency = one(db, "SELECT b.name FROM sub_accounts s JOIN brands b ON b.account_id = s.account_id AND b.id = s.brand_id WHERE s.id = $1::uuid", &[Param::from(ctx.tenant.sub_account_id.clone())]).await?.map(|row| row.string("name"));
    Ok(Some(match (sees_all, agency) {
        (true, None) => format!("{email} is already a User of this Account. Choose which Sub-accounts they reach in the list of Users."),
        (true, Some(_)) => format!("{email} is already a User of this Account. An Owner or Admin of the Account can add them to this Sub-account, in the Account's Team settings."),
        (false, None) => "This address can't be invited here. Ask an Owner or Admin who reaches every Sub-account.".to_owned(),
        (false, Some(agency)) => format!("This address can't be invited here. Ask {agency}."),
    }))
}

async fn invite(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let given = input.get("email").and_then(Value::as_str).unwrap_or_default();
    let email = lowered_email(given);
    if !is_email(&email) {
        return Err(invalid("email", format!("\"{given}\" is not an email address.")).into());
    }
    let sub = ctx.tenant.sub_account_id.clone();
    let reach = match &sub {
        None => input.get("reach").cloned().unwrap_or(Value::Null),
        Some(_) => Value::Null,
    };
    let named: Vec<String> = reach.get("subAccountIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    if sub.is_none() && reach.get("all").is_none() && named.is_empty() {
        return Err(invalid("reach", "Choose at least one Sub-account or select Every Sub-account for this invitation.").into());
    }
    let waiting = list(
        db,
        INVITATION,
        "o.data ->> 'status' = 'waiting' AND lower(o.data ->> 'email') = $2 AND o.sub_account_id IS NOT DISTINCT FROM $3::uuid AND (o.data ->> 'expiresAt')::timestamptz > now()",
        &[Param::from(email.as_str()), Param::from(sub.clone())],
    )
    .await?;
    let mine = call_reach_of(&ctx).await?;
    if waiting.iter().any(|before| before.get("reach").is_some_and(|reach| beyond(&mine, reach))) {
        return Err(invalid("email", format!("{email} already has an invitation waiting in this Account. Ask an Owner or Admin who reaches every Sub-account to change it.")).into());
    }
    for before in &waiting {
        let mut data = before.data_map();
        data.insert("status".into(), json!("cancelled"));
        save(&ctx, before, Value::Object(data)).await?;
    }
    let room = match &sub {
        None => None,
        Some(_) => Some(plan_room(&ctx, RoomKind::User, None).await?),
    };
    if let Some(room) = &room {
        if room.left.is_some_and(|left| left <= 0) {
            return Err(invalid("email", room.message.clone()).into());
        }
    }
    if not_by_a_person(&ctx) && !ctx.approved {
        let seat = room.as_ref().and_then(|r| r.seat_price.clone());
        let cost = seat.map(|seat| CostEstimate {
            amount_micros: seat.get("amountMicros").and_then(Value::as_f64).unwrap_or(0.0) as i64,
            currency: seat.get("currency").and_then(Value::as_str).unwrap_or_default().to_owned(),
            description: "A new seat on the Client plan, each month".to_owned(),
        });
        return Err(NeedsPerson {
            kind: SensitiveKind::KeysPermissionsPayments,
            message: "Inviting someone changes who may do what, so a person must approve it.".to_owned(),
            count: None,
            cost,
            later: false,
        }
        .into());
    }
    if let Some(refused) = refuse_user(&ctx, &email).await? {
        return Err(invalid("email", refused).into());
    }
    let role_given = input.get("role").cloned().unwrap_or(Value::Null);
    let role = usable_role(&ctx, &role_ref_of(&role_given), "role").await?;
    let manager = role_here(&ctx).await?;
    let wider = match &manager {
        None => Some("you hold no Role here".to_owned()),
        Some(manager) => widening_reason(&role, manager),
    };
    if let Some(wider) = wider {
        return Err(forbidden(format!("You cannot invite someone with a Role wider than your own: {wider}."), None).into());
    }
    let brand = match &sub {
        None => {
            one(
                db,
                "SELECT b.id FROM brands b
              WHERE b.account_id = tenancy.account_id()
              ORDER BY EXISTS (
                SELECT 1 FROM sub_accounts s WHERE s.account_id = b.account_id AND s.brand_id = b.id
                  AND s.id = ANY($2::uuid[]) AND tenancy.sub_account_live(s.account_id, s.id)
              ) DESC, b.id = $1 DESC, b.is_default DESC, b.created_at, b.id LIMIT 1",
                &[Param::from(ctx.tenant.brand_id.clone()), Param::array(&named)],
            )
            .await?
        }
        Some(sub) => one(db, "SELECT brand_id AS id FROM sub_accounts WHERE id = $1", &[Param::from(sub.as_str())]).await?,
    };
    let Some(brand_id) = brand.and_then(|b| b.str("id")) else { return Err(not_found().into()) };
    if sub.is_some() {
        plan_seat_add(&ctx, input.get("expectedSeatPrice")).await?;
    }
    let mut data = Map::new();
    data.insert("email".into(), json!(email));
    data.insert("role".into(), role_given);
    data.insert("reach".into(), reach);
    data.insert("brandId".into(), json!(brand_id));
    data.insert("status".into(), json!("waiting"));
    if let Some(days) = input.get("days").and_then(Value::as_i64) {
        data.insert("expiresAt".into(), json!(iso_string(db_now(&ctx).await? + days * 86_400_000)));
    }
    let made = create(&ctx, NewObject::new(INVITATION, Value::Object(data))).await?;
    let host = if ctx.tenant.brand_id.as_deref() == Some(brand_id.as_str()) { request_host(&ctx).await? } else { None };
    event(&ctx, "users.invited", json!({ "invitationId": made.id, "email": email, "brandId": brand_id, "host": host }));
    invitation_seen(&ctx, &made).await
}

pub fn invite_tool() -> Tool {
    platform_tool(Tool {
        name: "users.invite",
        title: "Invite a staff User",
        description: "Invites someone by email to work in this Sub-account, or, from Account scope, as Account staff in the businesses you select. They get an email in the Brand's name with a link that works for 7 days, or the `days` you choose; inviting them again replaces the invitation waiting, whose link stops working. Someone who already works in another Sub-account of the Account can be invited to this one too: they sign in as themselves and accept. Someone who was removed is invited again by the Account only, and joins as a new User, without what they had. Inviting changes who may do what, so an internal agent needs a person's approval.",
        input: z::object([
            ("email", z::string()),
            ("role", role_ref_schema()),
            ("reach", reach_schema().optional().describe("At Account scope, choose at least one Sub-account or every Sub-account. A business-scoped invitation uses the current Sub-account.")),
            ("days", z::number().int().min(1.0).max(365.0).optional().describe("How many days the link works for: 7 when left out. Whoever holds the link can accept, so keep it short.")),
            (
                "expectedSeatPrice",
                STAFF_SEAT_PRICE.clone().optional().describe("The recurring seat price shown before inviting, or null for an included seat. A newly chargeable or more expensive seat requires confirmation."),
            ),
        ]),
        output: invitation_schema(),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity { agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments) }),
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        includes: vec![PLAN_ROOM_CHECK, PLAN_SEAT_ADD],
        examples: vec![json!({ "email": "pat@example.com", "role": { "builtIn": "user" } })],
        handler: handler(invite),
        ..defaults()
    })
}

async fn add_person_of(ctx: &Ctx, email: &str, password: &str) -> Result<String, Error> {
    let refused = |message: String| -> Error { invalid("password", format!("The sign-in service refused this password: {message}.")).into() };
    let absent = || internal("Choosing a password as an Account is created is not set up on this server.");
    let Some(passwords) = passwords_of(ctx) else { return Err(absent()) };
    match passwords.add_person_of(&ctx.tenant.account_id, email, password).await {
        None => Err(absent()),
        Some(Ok(subject)) => Ok(subject),
        Some(Err(SignInError::Refused(refusal))) => Err(refused(refusal.0)),
        Some(Err(SignInError::Failed(error))) => Err(error),
    }
}

async fn owner_invite(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let given = input.get("email").and_then(Value::as_str).unwrap_or_default();
    let email = lowered_email(given);
    if !is_email(&email) {
        return Err(invalid("email", format!("\"{given}\" is not an email address.")).into());
    }
    let answer_link = input.get("answerLink") == Some(&Value::Bool(true));
    let key = if answer_link { link_key(&ctx)? } else { None };
    if answer_link && key.is_none() {
        return Err(internal("Invitation links are not set up on this server."));
    }
    let secret = key.map(|_| random_b64url(32));
    let brand_id = input.get("brandId").and_then(Value::as_str).unwrap_or_default().to_owned();
    let host = input.get("host").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut data = Map::new();
    data.insert("email".into(), json!(email));
    data.insert("role".into(), json!({ "builtIn": "owner" }));
    data.insert("reach".into(), json!({ "all": true }));
    data.insert("brandId".into(), json!(brand_id));
    data.insert("status".into(), json!("waiting"));
    if let Some(secret) = &secret {
        data.insert("linkHash".into(), json!(hash(secret)));
    }
    let made = create(&ctx, NewObject::new(INVITATION, Value::Object(data))).await?;
    let expires_at = made.get("expiresAt").cloned().unwrap_or(Value::Null);
    if let (Some(secret), Some(key)) = (&secret, &key) {
        let token = sign_claims(key, &json!({ "k": INVITATION_LINK, "i": made.id, "h": host, "b": brand_id, "s": secret }));
        let link = app_link(&host, &format!("/auth/invitations/open?token={token}"))?;
        return Ok(json!({ "id": made.id, "email": email, "expiresAt": expires_at, "link": link, "userId": null }));
    }
    if let Some(password) = input.get("password").and_then(Value::as_str) {
        let subject = add_person_of(&ctx, &email, password).await?;
        let accepted = accept_owner_invitation(&ctx, &made, &subject, input.get("name").and_then(Value::as_str)).await?;
        let user_id = accepted.text("userId").map(str::to_owned);
        event(&ctx, "users.joined", json!({ "invitationId": made.id, "userId": user_id, "brandId": brand_id }));
        let email_unconfirmed = input.get("emailUnconfirmed") == Some(&Value::Bool(true));
        if let Some(user_id) = user_id.as_deref().filter(|_| email_unconfirmed) {
            create(&ctx, NewObject::new(EMAIL_UNCONFIRMED_KIND, json!({ "what": EMAIL_UNCONFIRMED, "userId": user_id })).account()).await?;
            event(&ctx, EMAIL_CONFIRM_REQUESTED, json!({ "userId": user_id, "host": host, "brandId": brand_id }));
        }
        if let Some(user_id) = user_id.as_deref().filter(|_| input.get("passwordUnchosen") == Some(&Value::Bool(true))) {
            create(&ctx, NewObject::new(EMAIL_UNCONFIRMED_KIND, json!({ "what": PASSWORD_UNCHOSEN, "userId": user_id })).account()).await?;
        }
        let mut handover = Value::Null;
        if let Some(user_id) = user_id.clone().filter(|_| !email_unconfirmed) {
            let code = input.get("handover").and_then(Value::as_str).map_or_else(|| format!("pho_{}", random_b64url(32)), str::to_owned);
            let platform = platform_of(&ctx)?;
            let account_id = ctx.tenant.account_id.clone();
            let ticket = hash(&code);
            let (brand, at) = (brand_id.clone(), host.clone());
            ctx.keep(Box::new(move |_db: Db| {
                Box::pin(async move {
                    migrator(&platform)
                        .await?
                        .query(
                            "INSERT INTO identity.handover_tickets (account_id, ticket_sha256, user_id, brand_id, host, expires_at)
               SELECT u.account_id, $3, u.id, $4, lower($5), now() + interval '10 minutes'
                 FROM public.users u WHERE u.account_id = $1 AND u.id = $2 AND u.deactivated_at IS NULL",
                            &[Param::from(account_id), Param::from(user_id), Param::from(ticket), Param::from(brand), Param::from(at)],
                        )
                        .await?;
                    Ok(())
                })
            }));
            handover = json!(code);
        }
        return Ok(json!({ "id": made.id, "email": email, "expiresAt": expires_at, "link": null, "userId": user_id, "handover": handover }));
    }
    event(&ctx, "users.invited", json!({ "invitationId": made.id, "email": email, "brandId": brand_id, "host": host }));
    Ok(json!({ "id": made.id, "email": email, "expiresAt": expires_at, "link": null, "userId": null }))
}

pub fn owner_invite_tool() -> Tool {
    platform_tool(Tool {
        name: "users.owner.invite",
        title: "Invite a new Account's Owner",
        description: "Part of creating an Account: invites its Owner, reaching all of it, on its default Brand's app host, by email, with the link answered once to whoever created it, or accepted at once with the password a signing-up Owner chose. Anywhere else there is no such tool.",
        input: z::object([
            ("email", z::string()),
            ("brandId", id()),
            ("host", z::string().min(1).max(253)),
            ("answerLink", z::boolean().optional()),
            ("password", password_schema().optional()),
            ("name", z::string().max(200).optional()),
            ("emailUnconfirmed", z::literal(true).optional()),
            ("passwordUnchosen", z::literal(true).optional()),
            ("handover", not_a_guess(z::string().length(47).regex("^pho_[A-Za-z0-9_-]{43}$", None)).optional()),
        ]),
        output: z::object([
            ("id", id()),
            ("email", z::string()),
            ("expiresAt", instant()),
            ("link", z::string().nullable()),
            ("userId", id().nullable()),
            ("handover", z::string().nullable().optional()),
        ]),
        shown_once: vec!["link", "handover"],
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        scope: ToolScope::Account,
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        nested_in: Some(vec!["accounts.create", "accounts.first-run", "accounts.signup.create"]),
        examples: vec![json!({ "email": "owner@dunmore.example", "brandId": EXAMPLE_ID, "host": "dunmore-digital.brand-host.net" })],
        handler: handler(owner_invite),
        ..defaults()
    })
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input.get("id").and_then(Value::as_str).unwrap_or_default();
    let Some(found) = find_here(&ctx, INVITATION, id, true, false).await? else { return Err(not_found().into()) };
    require_invitation_in_reach(&ctx, id).await?;
    let shown = invitation_seen(&ctx, &found).await?;
    let status = invitation_status(&shown).map(str::to_owned);
    if matches!(status.as_deref(), Some("cancelled" | "expired")) {
        return Ok(kept(&ctx, shown));
    }
    if status.as_deref() != Some("waiting") {
        return Err(invalid("id", format!("This invitation is already {}.", status.as_deref().unwrap_or("undefined"))).into());
    }
    let mut data = found.data_map();
    data.insert("status".into(), json!("cancelled"));
    let saved = save(&ctx, &found, Value::Object(data)).await?;
    invitation_seen(&ctx, &saved).await
}

pub fn cancel_tool() -> Tool {
    platform_tool(Tool {
        name: "users.invitations.cancel",
        title: "Cancel an invitation",
        description: "Cancels a waiting invitation, so its link stops working.",
        input: z::object([("id", id())]),
        output: invitation_schema(),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(cancel),
        ..defaults()
    })
}

async fn copy_link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input.get("id").and_then(Value::as_str).unwrap_or_default();
    let me = require_user(&ctx.tenant)?;
    let Some(found) = find_here(&ctx, INVITATION, id, false, false).await?.filter(|f| f.get("operator") != Some(&Value::Bool(true))) else { return Err(not_found().into()) };
    require_invitation_in_reach(&ctx, id).await?;
    let status = invitation_status(&invitation_seen(&ctx, &found).await?).unwrap_or_default().to_owned();
    if status != "waiting" {
        return Err(invalid("id", format!("This invitation is already {status}.")).into());
    }
    let m = migrator(&platform_of(&ctx)?).await?;
    if held(&m, &ctx.tenant.account_id, id, Some(&me)).await? {
        return Err(forbidden("This invitation gives more than you may give, or can't be accepted any more.", None).into());
    }
    if not_by_a_person(&ctx) && !ctx.approved {
        return Err(NeedsPerson {
            kind: SensitiveKind::KeysPermissionsPayments,
            message: "Whoever has an invitation's link can accept it, so a person must approve this.".to_owned(),
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    let brand_id = found.text("brandId").unwrap_or_default();
    let given = if ctx.tenant.brand_id.as_deref() == Some(brand_id) { request_host(&ctx).await? } else { None };
    let (Some(key), Some(host)) = (link_key(&ctx)?, link_host(&m, &ctx.tenant.account_id, brand_id, given.as_deref()).await?) else {
        return Err(internal("Invitation links are not set up on this server."));
    };
    log_saved(&ctx, &found, found.clone());
    let token = sign_claims(&key, &json!({ "k": COPIED_LINK, "i": found.id, "h": host, "b": brand_id, "u": me }));
    Ok(json!({ "link": app_link(&host, &format!("/auth/invitations/open?token={token}"))? }))
}

pub fn link_tool() -> Tool {
    platform_tool(Tool {
        name: "users.invitations.link",
        title: "Copy an invitation's link",
        description: "Answers a link to a waiting invitation, to give to its person yourself when the email doesn't arrive. The emailed link and links copied before keep working; all of them stop when the invitation is sent again, cancelled, accepted or expires. Whoever has the link can accept, and is asked to confirm the email address afterwards. An internal agent needs a person's approval.",
        input: z::object([("id", id())]),
        output: z::object([("link", z::string())]),
        shown_once: vec!["link"],
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A link that was given cannot be called back; cancelling the invitation stops it."),
        sensitive: Some(Sensitivity { agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments) }),
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(copy_link),
        ..defaults()
    })
}

async fn invitation_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = list(
        db_of(&ctx)?,
        INVITATION,
        &format!("o.sub_account_id IS NOT DISTINCT FROM $2::uuid AND o.data->>'status' = 'waiting' AND o.data->'operator' IS DISTINCT FROM 'true'::jsonb AND NOT platform_invitation_dead(o.account_id, o.id) AND {INVITATION_REACHED}"),
        &[Param::from(ctx.tenant.sub_account_id.clone())],
    )
    .await?;
    let mut invitations: Vec<Value> = invitations_seen(&ctx, &found).await?.into_iter().filter(|shown| invitation_status(shown) == Some("waiting")).collect();
    invitations.reverse();
    Ok(json!({ "invitations": invitations }))
}

pub fn list_tool() -> Tool {
    platform_tool(Tool {
        name: "users.invitations.list",
        title: "List waiting invitations",
        description: "Lists the invitations made here that still wait to be accepted, newest first, so a team shows who is invited before they join. Accepted, cancelled and expired ones are left out, and those whose sender may no longer give what they offer.",
        input: z::object([]),
        output: z::object([("invitations", z::array(invitation_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({})],
        handler: handler(invitation_list),
        ..defaults()
    })
}

fn expired_token() -> Error {
    invalid("token", "This invitation expired. Ask whoever invited you to send a new one.").into()
}

struct Linked {
    found: PlatformObject,
    secret: String,
    copied: bool,
}

async fn linked_invitation(ctx: &Ctx, token: &str) -> Result<Linked, Error> {
    let key = link_key(ctx)?;
    let read = key.as_ref().and_then(|key| read_claims(key, token));
    let platform = platform_of(ctx)?;
    let m = migrator(&platform).await?;
    let account = FindOptions { account_id: Some(ctx.tenant.account_id.as_str()), ..FindOptions::default() };
    if read.is_none() && operator_key(token) {
        let found = match operator_key_invitation(&m, ctx, token).await? {
            None => None,
            Some(id) => find(&m, INVITATION, &id, account).await?,
        };
        let Some(found) = found.filter(|f| f.get("operator") == Some(&Value::Bool(true)) && same_hash(&hash(token), f.text("linkHash"))) else {
            return Err(not_found().into());
        };
        if invitation_status(&invitation_out(&found, db_now(ctx).await?)) == Some("expired") {
            return Err(expired_token());
        }
        return Ok(Linked { found, secret: token.to_owned(), copied: false });
    }
    let claims = match read {
        Some(Value::Null) | None => json!({}),
        Some(claims) => claims,
    };
    let host = request_host(ctx).await?;
    let brand = ctx.tenant.brand_id.clone().map_or(Value::Null, Value::String);
    let copier = claims.get("u").and_then(Value::as_str).filter(|_| claims.get("k") == Some(&json!(COPIED_LINK)));
    let copied = copier.is_some();
    let (Some(Value::String(i)), Some(key)) = (claims.get("i"), &key) else { return Err(not_found().into()) };
    let secret = if copied { link_secret(key, i) } else { claims.get("s").and_then(Value::as_str).unwrap_or_default().to_owned() };
    let Some(host) = host else { return Err(not_found().into()) };
    if (!copied && claims.get("k") != Some(&json!(INVITATION_LINK))) || claims.get("h") != Some(&Value::String(host)) || claims.get("b") != Some(&brand) {
        return Err(not_found().into());
    }
    let found = find(&m, INVITATION, i, account).await?;
    let Some(found) = found.filter(|f| f.get("brandId") == claims.get("b") && f.text("status") == Some("waiting") && (copied || same_hash(&hash(&secret), f.text("linkHash")))) else {
        return Err(not_found().into());
    };
    if invitation_status(&invitation_out(&found, db_now(ctx).await?)) == Some("expired") {
        return Err(expired_token());
    }
    if held(&m, &ctx.tenant.account_id, i, copier).await? {
        return Err(not_found().into());
    }
    Ok(Linked { found, secret, copied })
}

fn invitation_page() -> z::Schema {
    z::object([("email", z::string()), ("brandName", z::string()), ("subAccountName", z::string().nullable()), ("expiresAt", instant()), ("passkey", z::boolean()), ("signIn", z::enumeration(&["needed", "done"]).optional())])
}

async fn invitation_open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Linked { found, .. } = linked_invitation(&ctx, input.get("token").and_then(Value::as_str).unwrap_or_default()).await?;
    let m = migrator(&platform_of(&ctx)?).await?;
    let brand = one(
        &m,
        "SELECT name FROM brands WHERE account_id = $1 AND id = $2",
        &[Param::from(ctx.tenant.account_id.as_str()), Param::from(found.text("brandId"))],
    )
    .await?;
    let mut out = Map::new();
    out.insert("email".into(), found.get("email").cloned().unwrap_or(Value::Null));
    out.insert("brandName".into(), json!(brand.and_then(|b| b.str("name")).unwrap_or_default()));
    out.insert(
        "subAccountName".into(),
        match &found.sub_account_id {
            None => Value::Null,
            Some(sub) => json!(business_name(&m, &Place::new(sub.as_str(), ctx.tenant.account_id.as_str())).await?),
        },
    );
    out.insert("expiresAt".into(), found.get("expiresAt").cloned().unwrap_or(Value::Null));
    out.insert("passkey".into(), json!(found.get("operator") == Some(&Value::Bool(true))));
    let email = found.text("email").unwrap_or_default();
    let user = one(&m, "SELECT id FROM users WHERE account_id = $1 AND email = $2 AND deactivated_at IS NULL", &[Param::from(ctx.tenant.account_id.as_str()), Param::from(email)]).await?;
    if let (Some(user), Some(_)) = (user, &found.sub_account_id) {
        let theirs = acting_user(&ctx.tenant).as_deref() == Some(user.string("id").as_str());
        out.insert("signIn".into(), json!(if theirs { "done" } else { "needed" }));
        if !theirs {
            let (name, domain) = email.split_once('@').unwrap_or_default();
            out.insert("email".into(), json!(format!("{}***@{domain}", name.chars().take(1).collect::<String>())));
        }
    }
    Ok(Value::Object(out))
}

pub fn open_tool() -> Tool {
    platform_tool(Tool {
        name: "auth.invitations.open",
        title: "Open an invitation link",
        description: "Opens the link an invitation email gave, on the sign-in pages of the Brand's host it was sent for: who it invites, to which Sub-account (null: the whole Account), until when. An expired one says so. signIn is there when the person is a User of the Account already: needed until they sign in themselves (their email is then hidden in part), done once they have, and they accept with auth.invitations.join.",
        input: z::object([("token", bearer_text(z::string().min(1).max(2000)))]),
        output: invitation_page(),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: vec![PrincipalKind::Visitor, PrincipalKind::User],
        permission: Permission { module: "contacts", action: RoleAction::View },
        caller_own: true,
        visitor: Some(host_visitor(None)),
        examples: vec![json!({ "token": "token-from-the-email" })],
        handler: handler(invitation_open),
        ..defaults()
    })
}

async fn forget_removed(ctx: &Ctx, passwords: &Arc<dyn PasswordService>, host: &str, email: &str) -> Result<(), Error> {
    let m = migrator(&platform_of(ctx)?).await?;
    let removed = one(&m, "SELECT 1 FROM users WHERE account_id = $1 AND email = $2 AND deactivated_at IS NOT NULL", &[Param::from(ctx.tenant.account_id.as_str()), Param::from(email)]).await?;
    if removed.is_some() {
        passwords.remove_person(host, email).await?;
    }
    Ok(())
}

async fn operator_person(passwords: Option<&Arc<dyn PasswordService>>, host: &str, email: &str) -> Result<String, Error> {
    let Some(passwords) = passwords else { return Err(internal("Sign-in is not set up on this host.")) };
    Ok(passwords.add_person(host, email, &random_b64url(48)).await?)
}

async fn invitation_passkey(input: Value, ctx: Ctx) -> Result<Value, Error> {
    ctx.activity.keep();
    if let Some(address) = &ctx.client_address {
        ctx.services.count_attempt(passkey_challenge_address().name, address).await?;
    }
    let Linked { found, secret, .. } = linked_invitation(&ctx, input.get("token").and_then(Value::as_str).unwrap_or_default()).await?;
    let host = request_host(&ctx).await?;
    if found.get("operator") != Some(&Value::Bool(true)) {
        return Err(invalid("token", "This invitation is accepted with a password.").into());
    }
    let passwords = passwords_of(&ctx);
    let (Some(host), Some(service)) = (host, passwords.clone()) else { return Err(internal("Passkeys are not set up on this host.")) };
    check_invitation(&ctx, &found, &secret).await?;
    let email = found.text("email").unwrap_or_default().to_owned();
    operator_person(passwords.as_ref(), &host, &email).await?;
    let started = match service.start_passkey(&host, &email).await {
        None => return Err(internal("Passkeys are not set up on this host.")),
        Some(started) => started?,
    };
    let Some(started) = started else { return Err(internal("The sign-in service could not start a passkey here.")) };
    Ok(json!({ "passkeyId": started.passkey_id, "options": started.options }))
}

pub fn passkey_tool() -> Tool {
    platform_tool(Tool {
        name: "auth.invitations.passkey-options",
        title: "Start registering a passkey for an invitation",
        description: "For one of our Operators' invitations, on the sign-in pages: the passkey registration the browser's authenticator answers, which auth.invitations.accept then takes with the link. Operators sign in with a passkey only.",
        input: z::object([("token", bearer_text(z::string().min(1).max(2000)))]),
        output: z::object([("passkeyId", z::string()), ("options", z::unknown())]),
        tables: vec!["tool_attempts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A passkey registration that is never answered changes nothing."),
        principals: vec![PrincipalKind::Visitor],
        permission: Permission { module: "users", action: RoleAction::Create },
        visitor: Some(host_visitor(None)),
        attempt_limits: vec![passkey_challenge_address()],
        examples: vec![json!({ "token": "token-from-the-link" })],
        handler: handler(invitation_passkey),
        ..defaults()
    })
}

async fn invitation_accept(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (first, last) = (named(&input, "firstName")?.unwrap_or_default(), named(&input, "lastName")?.unwrap_or_default());
    let Linked { found, secret, copied } = linked_invitation(&ctx, input.get("token").and_then(Value::as_str).unwrap_or_default()).await?;
    let host = request_host(&ctx).await?;
    let passwords = passwords_of(&ctx);
    let (Some(service), Some(host)) = (passwords.clone(), host) else { return Err(internal("Sign-in is not set up on this host.")) };
    let m = migrator(&platform_of(&ctx)?).await?;
    if copied {
        keep_link(&m, &ctx.tenant.account_id, &found.id, &secret).await?;
    }
    check_invitation(&ctx, &found, &secret).await?;
    let email = found.text("email").unwrap_or_default().to_owned();
    let subject = if found.get("operator") == Some(&Value::Bool(true)) {
        if input.get("password").is_some() {
            return Err(invalid("password", "Our Operators sign in with a passkey, never a password: register one instead.").into());
        }
        let Some(passkey) = input.get("passkey") else { return Err(invalid("passkey", "Register a passkey to accept this invitation.").into()) };
        let subject = operator_person(passwords.as_ref(), &host, &email).await?;
        if !service.add_passkey(&host, &email, passkey).await? {
            return Err(invalid("passkey", "The passkey was not registered; try again.").into());
        }
        subject
    } else {
        let Some(password) = input.get("password").and_then(Value::as_str) else { return Err(invalid("password", "Choose a password.").into()) };
        if let Some(problem) = password_too_long(password) {
            return Err(invalid("password", problem).into());
        }
        forget_removed(&ctx, &service, &host, &email).await?;
        service.add_person(&host, &email, password).await.map_err(crate::auth::refused_password)?
    };
    let operator = found.get("operator") == Some(&Value::Bool(true));
    let accepted = accept_invitation(&ctx, &found, &secret, &subject).await?;
    let user_id = accepted.text("userId").unwrap_or_default().to_owned();
    event(&ctx, "users.joined", json!({ "invitationId": found.id, "userId": user_id, "brandId": found.get("brandId") }));
    let brand_id = found.text("brandId").map(str::to_owned);
    let (Some(brand_id), false) = (brand_id, operator || user_id.is_empty()) else { return Ok(json!({ "userId": user_id, "email": email })) };
    if copied {
        let reach = found.sub_account_id.as_ref().map_or_else(|| found.get("reach").cloned().unwrap_or(Value::Null), |sub| json!({ "subAccountIds": [sub] }));
        let given = json!({ "subAccountId": found.sub_account_id, "role": found.get("role"), "reach": reach });
        m.execute(
            "INSERT INTO platform_objects (account_id, id, kind, data) VALUES ($1, $2, $3, $4::jsonb)",
            &[Param::from(ctx.tenant.account_id.as_str()), Param::from(uuidv7()), Param::from(EMAIL_UNCONFIRMED_KIND), Param::json(&json!({ "what": EMAIL_UNCONFIRMED, "userId": user_id, "given": given }))],
        )
        .await?;
        event(&ctx, EMAIL_CONFIRM_REQUESTED, json!({ "userId": user_id, "host": host, "brandId": brand_id }));
    }
    let code = format!("{}_{}", if copied { PASSWORD_JUST_CHOSEN } else { "pho" }, random_b64url(32));
    let platform = platform_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let (ticket, user, at) = (hash(&code), user_id.clone(), host.clone());
    ctx.keep(Box::new(move |_db: Db| {
        Box::pin(async move {
            let m = migrator(&platform).await?;
            if !(first.is_empty() && last.is_empty()) {
                m.query("UPDATE public.users SET first_name = $3, last_name = $4 WHERE account_id = $1 AND id = $2", &[Param::from(account_id.as_str()), Param::from(user.as_str()), Param::from(first), Param::from(last)]).await?;
            }
            m.query(
                "INSERT INTO identity.handover_tickets (account_id, ticket_sha256, user_id, brand_id, host, expires_at)
               SELECT u.account_id, $3, u.id, $4, lower($5), now() + interval '10 minutes'
                 FROM public.users u WHERE u.account_id = $1 AND u.id = $2 AND u.deactivated_at IS NULL",
                &[Param::from(account_id), Param::from(user), Param::from(ticket), Param::from(brand_id), Param::from(at)],
            )
            .await?;
            Ok(())
        })
    }));
    let next = app_link(&host, &format!("/sign-in?handover={}", madops_base::js::encode_uri_component(&code)))?;
    Ok(json!({ "userId": user_id, "email": email, "next": next }))
}

async fn invitation_join(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Linked { found, secret, copied } = linked_invitation(&ctx, input.get("token").and_then(Value::as_str).unwrap_or_default()).await?;
    let (Some(me), Some(sub)) = (acting_user(&ctx.tenant), found.sub_account_id.clone()) else { return Err(not_found().into()) };
    if copied {
        keep_link(&migrator(&platform_of(&ctx)?).await?, &ctx.tenant.account_id, &found.id, &secret).await?;
    }
    let db = db_of(&ctx)?;
    if given_by_copy(db, &ctx.tenant.account_id, &me).await?.is_some() {
        return Err(forbidden("Confirm your email address first, then open this link again.", None).into());
    }
    let before = lock_user_version(db, &ctx.tenant.account_id, &me).await?.unwrap_or_default();
    let reach = reach_of(db, &me).await?;
    db.query("SELECT platform_invitation_join($1, $2)", &[Param::from(found.id.as_str()), Param::from(secret)]).await.map_err(invitation_error)?;
    log_user(&ctx, "platform.user-reach", &me, Some(reach), reach_of(db, &me).await?, before, version_of(db, &me).await?);
    event(&ctx, "users.joined", json!({ "invitationId": found.id, "userId": me, "brandId": found.get("brandId"), "role": found.get("role") }));
    Ok(json!({ "subAccountId": sub }))
}

pub fn join_tool() -> Tool {
    platform_tool(Tool {
        name: "auth.invitations.join",
        title: "Accept an invitation as a User",
        description: "Accepts an invitation to one more Sub-account of the Account for the signed-in User it was sent to: they work there too, with the Role it gives. Their sign-in and their other Sub-accounts stay as they are.",
        input: z::object([("token", bearer_text(z::string().min(1).max(2000)))]),
        output: z::object([("subAccountId", id())]),
        scope: ToolScope::Account,
        tables: vec!["platform_objects", "user_reach", "sub_account_user_roles"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::User],
        permission: Permission { module: "contacts", action: RoleAction::View },
        caller_own: true,
        examples: vec![json!({ "token": "token-from-the-email" })],
        handler: handler(invitation_join),
        ..defaults()
    })
}

pub fn accept_tool() -> Tool {
    platform_tool(Tool {
        name: "auth.invitations.accept",
        title: "Accept an invitation",
        description: "Accepts an invitation on the sign-in pages, choosing a password: its person becomes a User with the Role and reach it gives, signing in with that password on the Brand's hosts, under the name given. Its own User of this Account, whatever other Accounts they work for. next is where the page signs them in straight away, once, within ten minutes. One of our Operators' invitations takes the passkey registered for it (auth.invitations.passkey-options) instead, and no password, and answers no next.",
        input: z::object([
            ("token", bearer_text(z::string().min(1).max(2000))),
            ("password", password_schema().optional()),
            ("firstName", z::string().max(200).optional()),
            ("lastName", z::string().max(200).optional()),
            ("passkey", not_a_guess(z::object([("passkeyId", z::string().min(1).max(200)), ("credential", z::unknown())])).optional()),
        ]),
        output: z::object([("userId", id()), ("email", z::string()), ("next", z::string().optional())]),
        shown_once: vec!["next"],
        tables: vec!["platform_objects", "users"],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::Visitor],
        permission: Permission { module: "users", action: RoleAction::Create },
        visitor: Some(host_visitor(Some("auth.invitations.open"))),
        examples: vec![json!({ "token": "token-from-the-email", "firstName": "Sam", "lastName": "Reed", "password": "correct horse battery staple" })],
        handler: handler(invitation_accept),
        ..defaults()
    })
}

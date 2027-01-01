// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, VisibleOptions, db_of, find_records, invalid, json_object, not_found, opt_text, place_of, record_tool, records_with, text, visible_record};
use madops_base::shared::js::{to_lower, trim};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::earn::{SIGN_UP_SLACK_MS, Sale, earn, email_hash, latest_referral, referral_saved, take_earners};
use crate::schemas::id;
use crate::store::{MODULE, REF_TOKEN_KIND, Take, affiliate_by_token, kept_contact, load_affiliate, load_program, merged_with_email, take_referenced, with_place};
use crate::tools::commissions::{commission_saved, in_program, load_commissions};

async fn new_contact_with_email(db: &Db, place: &Place, email: &str, now: i64) -> Result<Option<String>, Error> {
    for id in records_with(db, place, "contact", "email", &to_lower(trim(email))).await? {
        let made = find_records(db, place, std::slice::from_ref(&id), false).await?.get(&id).cloned();
        if let Some(made) = made {
            if made.kind == "contact" && made.deleted_at.is_none() && date_parse(&made.created_at).is_some_and(|at| at >= now - SIGN_UP_SLACK_MS) {
                return Ok(Some(id));
            }
        }
    }
    for merged in merged_with_email(db, place, &email_hash(email), &iso_ms(now - SIGN_UP_SLACK_MS)).await? {
        if let Some(kept) = kept_contact(db, place, &merged).await? {
            return Ok(Some(kept));
        }
    }
    Ok(None)
}

async fn live_contact(db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    let named = find_records(db, place, &[id.to_owned()], false).await?.get(id).cloned();
    Ok(named.is_some_and(|n| n.kind == "contact" && n.deleted_at.is_none()))
}

fn refused_quietly(ctx: &Ctx, affiliate_id: &str) -> Value {
    ctx.activity.event(BusinessEventInput::new("affiliates.referral.ignored", json_object(&json!({ "affiliateId": affiliate_id }))));
    json!({ "referralId": null, "affiliateId": affiliate_id, "recorded": false })
}

async fn record(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
    let ref_token = input.get("ref").and_then(Value::as_str);
    let affiliate_id = input.get("affiliateId").and_then(Value::as_str);
    let given_contact = input.get("contactId").and_then(Value::as_str).map(str::to_owned);
    let email = input.get("email").and_then(Value::as_str);
    if ref_token.is_none() && (visitor || affiliate_id.is_none()) {
        return Err(invalid("ref", "Give the affiliate's referral token (ref) or, as staff, their id (affiliateId).").into());
    }
    let found = match ref_token {
        Some(token) => affiliate_by_token(db, &place, token).await?,
        None => load_affiliate(db, &place, affiliate_id.unwrap_or(""), false).await?,
    };
    let Some(found) = found.filter(|f| f.deleted_at.is_none() && affiliate_id.is_none_or(|a| a == f.id)) else { return Err(not_found().into()) };
    in_program(&found, &input)?;
    if given_contact.is_none() && email.is_none() {
        return Err(invalid("contactId", "Name the Contact who was referred (contactId), or the email address they signed up with.").into());
    }
    if visitor && given_contact.is_some() && ctx.via.is_empty() {
        return Err(invalid("contactId", "Give the email address you signed up with.").into());
    }
    let now = ctx.now();
    let mut contact_id = match (&given_contact, email) {
        (Some(id), _) => Some(id.clone()),
        (None, Some(email)) => new_contact_with_email(db, &place, email, now).await?,
        (None, None) => None,
    };
    let contacts: Vec<String> = contact_id.iter().cloned().collect();
    take_referenced(db, &place, Take { contacts: &contacts, ..Take::default() }).await?;
    if let Some(named) = &given_contact {
        if visitor {
            if !live_contact(db, &place, named).await? {
                return Err(not_found().into());
            }
        } else if visible_record(&ctx, &place, named, VisibleOptions::default()).await?.kind != "contact" {
            return Err(not_found().into());
        }
    } else if let Some(id) = contact_id.clone() {
        if !live_contact(db, &place, &id).await? {
            let kept = kept_contact(db, &place, &id).await?;
            contact_id = None;
            if let Some(kept) = kept {
                take_referenced(db, &place, Take { contacts: std::slice::from_ref(&kept), ..Take::default() }).await?;
                if live_contact(db, &place, &kept).await? {
                    contact_id = Some(kept);
                }
            }
        }
    }
    take_earners(db, &place, &found.id).await?;
    let affiliate = load_affiliate(db, &place, &found.id, false).await?;
    let Some(affiliate) = affiliate.filter(|a| a.deleted_at.is_none()) else { return Err(not_found().into()) };
    let program = load_program(db, &place, &affiliate.program_id, false).await?;
    let Some(program) = program.filter(|p| affiliate.status == "active" && p.deleted_at.is_none()) else { return Ok(refused_quietly(&ctx, &affiliate.id)) };
    if contact_id.as_deref() == Some(affiliate.contact_id.as_str()) {
        return Ok(refused_quietly(&ctx, &affiliate.id));
    }
    let clicked = input.get("clickedAt").and_then(Value::as_str).and_then(date_parse);
    if clicked.is_some_and(|at| at + program.referral_window_days * 86_400_000 <= now) {
        return Ok(refused_quietly(&ctx, &affiliate.id));
    }
    let id = new_id();
    let at = iso_ms(now);
    let expires = iso_ms(now + program.referral_window_days * 86_400_000);
    let hash = match (email, &given_contact) {
        (Some(email), None) => Some(email_hash(email)),
        _ => None,
    };
    let source = if visitor { "link" } else { "manual" };
    db.query(
        "INSERT INTO affiliate_referrals (sub_account_id, account_id, id, affiliate_id, contact_id, email_hash, source, at, expires_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        &with_place(&place, vec![text(&id), text(&affiliate.id), opt_text(contact_id.clone()), opt_text(hash.clone()), text(source), text(&at), text(&expires)]),
    )
    .await?;
    referral_saved(&ctx, &affiliate, &id, contact_id.as_deref(), source, &at, &expires);
    if let Some(contact) = &contact_id {
        if program.commission_per() == "contact" && program.commission_type() == "fixed" {
            let pays = hash.is_none() || latest_referral(db, &place, contact, now, None).await?.is_some_and(|r| r.affiliate_id == affiliate.id);
            if pays {
                let sale = Sale {
                    key: format!("contact:{contact}"),
                    kind: "sign-up",
                    payment_id: None,
                    customer_contact_id: Some(contact.clone()),
                    sale_micros: 0,
                    currency: program.commission_currency(),
                    product_ids: None,
                    coupon_code: None,
                    at: now,
                    description: Some("A referred Contact signed up".into()),
                };
                let made = earn(&ctx, &place, &sale, &affiliate.id).await?;
                let fresh: Vec<String> = made.iter().filter(|e| e.made).map(|e| e.id.clone()).collect();
                for c in load_commissions(db, &place, &fresh).await? {
                    commission_saved(&ctx, &c, None);
                }
            }
        }
    }
    Ok(json!({ "referralId": id, "affiliateId": affiliate.id, "recorded": true }))
}

pub fn tools() -> Vec<Tool> {
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Visitor);
    vec![record_tool(Tool {
        name: "affiliates.referrals.record",
        title: "Record a referral",
        description: "Records that an affiliate referred a customer, by the affiliate's referral token (ref: the last part of their referral link) or, for staff and workflows, the affiliate's id. A visitor signing up through the link gives their email; staff and workflows give the Contact (contactId). The latest referral wins for the program's referral window. A paused or removed affiliate, a deleted program, or a Contact referring themselves records nothing (recorded: false). A program paying per new Contact earns its amount here, once per Contact.",
        input: z::object([
            ("ref", z::string().min(22).max(64).optional()),
            ("affiliateId", id().optional()),
            ("programId", id().optional().describe("Refused when the affiliate is in another program.")),
            ("contactId", id().optional()),
            ("email", z::string().trim().email().max(320).optional()),
            ("clickedAt", z::datetime().optional().describe("When the customer followed the link: past the program's referral window nothing is recorded.")),
        ]),
        output: z::object([("referralId", id().nullable()), ("affiliateId", id()), ("recorded", z::boolean())]),
        tables: vec!["affiliate_referrals", "affiliate_commissions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A referral is what happened; a later referral of the same Contact wins over it."),
        principals,
        permission: Permission { module: MODULE, action: RoleAction::Create },
        visitor: Some(VisitorEntry {
            turnstile: false,
            token: Arc::new(|input: &Value| input.get("ref").and_then(Value::as_str).map(|value| PublicToken { kind: REF_TOKEN_KIND.into(), value: value.to_owned() })),
            host: false,
            portal_host: false,
            form_on: None,
            may_call: Vec::new(),
            own_object: false,
            proves: None,
            allowed_hosts: None,
        }),
        examples: vec![json!({ "affiliateId": EXAMPLE_ID, "contactId": EXAMPLE_ID }), json!({ "ref": "AbCdEfGhIjKlMnOpQrStUvWx", "email": "bob@example.com" })],
        handler: handler(record),
        ..Tool::default()
    })]
}

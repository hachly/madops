// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::record::kinds::standard_values;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::auth::request_link;
use super::common::{ID, actor, held_contacts, instant, require_contacts, visible_contacts};
use super::entitlements::{GrantOptions, MEMBER_INVITED, MEMBER_REMOVED, end_offer, grant_offer};
use crate::access::{EntitlementFilter, entitlements_of};
use crate::members::{HolderOptions, MemberRow, MemberWrite, contact_name, email_holder, is_member, keep_invited_email, live_member, log_member, member_out, member_row, put_member};
use crate::store::{Find, MEMBERSHIPS, get_object, member_data};
use crate::util::{event, unique};

pub fn member_out_schema() -> Schema {
    z::object([
        ("contactId", ID.clone()),
        ("name", z::string().nullable()),
        ("status", z::enumeration(&["invited", "active", "removed", "deleted"])),
        ("invitedAt", instant().nullable()),
        ("joinedAt", instant().nullable()),
        ("removedAt", instant().nullable()),
    ])
}

async fn out(ctx: &Ctx, place: &Place, row: &MemberRow) -> Result<Value, Error> {
    Ok(member_out(row, contact_name(ctx, place, &row.contact_id).await?))
}

fn ids_of(input: &Value, key: &str) -> Vec<String> {
    input.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn filled(values: Option<&serde_json::Map<String, Value>>, key: &str) -> bool {
    matches!(values.and_then(|v| v.get(key)), Some(Value::String(s)) if !js::trim(s).is_empty())
}

async fn invite(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let mut offers = Vec::new();
    for id in unique(&ids_of(&input, "offerIds")) {
        let offer = get_object(db, &place, "offer", &id, Find { lock: true, trash: false }).await?;
        if offer.status != "published" {
            return Err(invalid("offerIds", &format!("\"{}\" is a draft: a draft Offer cannot be granted until it is published.", offer.name)).into());
        }
        offers.push(offer);
    }
    let asked = ids_of(&input, "contactIds");
    let contacts = held_contacts(&ctx, db, &place, &asked).await?;
    let reach = standard_values(db, &place, "contact", &contacts, &["email".to_owned(), "phone".to_owned()], false).await?;
    let mut made: Vec<MemberRow> = Vec::new();
    let mut already: Vec<MemberRow> = Vec::new();
    let mut twins: Vec<(String, String)> = Vec::new();
    for contact_id in &contacts {
        let values = reach.get(contact_id);
        let email = filled(values, "email");
        let phone = filled(values, "phone");
        if !email && !phone {
            return Err(invalid("contactIds", "A Member needs an email or a phone to sign in; add one to the Contact first. Nothing was written.").into());
        }
        let before = member_row(db, &place, contact_id, true).await?;
        if let Some(b) = before.as_ref().filter(|b| is_member(Some(b))) {
            already.push(b.clone());
            continue;
        }
        let holder = if email {
            let address = values.and_then(|v| v.get("email")).and_then(Value::as_str).unwrap_or("").to_owned();
            email_holder(db, &place, &address, HolderOptions { except: Some(contact_id.clone()), claimed_only: false }).await?
        } else {
            None
        };
        if let Some(holder) = holder {
            if !already.iter().any(|m| m.contact_id == holder.contact_id) {
                twins.push((contact_id.clone(), holder.contact_id.clone()));
                already.push(holder);
            } else {
                twins.push((contact_id.clone(), holder.contact_id.clone()));
            }
            continue;
        }
        let after = put_member(
            db,
            &place,
            contact_id,
            at_ms,
            MemberWrite {
                status: "invited".to_owned(),
                invited_at: Some(at_ms),
                invited_by: actor(&ctx),
                joined_at: None,
                removed_at: None,
                profile: before.as_ref().map_or_else(|| json!({}), |b| b.profile.clone()),
            },
        )
        .await?;
        keep_invited_email(db, &place, contact_id).await?;
        log_member(&ctx, before.as_ref(), &after);
        event(&ctx, MEMBER_INVITED, Some(("contact", contact_id)), json!({ "contactId": contact_id }));
        request_link(&ctx, db, &place, contact_id, "invite").await?;
        for offer in &offers {
            grant_offer(&ctx, db, &place, offer, contact_id, GrantOptions { source: "hand".to_owned(), make_member: false, ..GrantOptions::default() }).await?;
        }
        made.push(after);
    }
    let members: Vec<&MemberRow> = already.iter().filter(|m| !twins.iter().any(|(_, holder)| *holder == m.contact_id) || asked.contains(&m.contact_id)).collect();
    let mut names = Vec::new();
    for m in &members {
        names.push(contact_name(&ctx, &place, &m.contact_id).await?.unwrap_or_else(|| "A Contact".to_owned()));
    }
    let mut sentences = Vec::new();
    if !members.is_empty() {
        sentences.push(format!("{} {} already a Member of this portal: no second Member is made.", names.join(", "), if members.len() == 1 { "is" } else { "are" }));
    }
    for (contact_id, holder) in &twins {
        let one = contact_name(&ctx, &place, contact_id).await?.unwrap_or_else(|| "A Contact".to_owned());
        let other = contact_name(&ctx, &place, holder).await?.unwrap_or_else(|| "A Contact".to_owned());
        sentences.push(format!("{one} has the email {other} signs in to this portal with, and one email is one Member: no second Member is made."));
    }
    let message = if sentences.is_empty() { Value::Null } else { json!(format!("{} Resend a sign-in link with memberships.links.resend.", sentences.join(" "))) };
    let mut shown = Vec::new();
    for m in made.iter().chain(already.iter()) {
        shown.push(out(&ctx, &place, m).await?);
    }
    let answer = json!({ "members": shown, "alreadyMembers": already.iter().map(|m| m.contact_id.clone()).collect::<Vec<_>>(), "message": message });
    Ok(if made.is_empty() { kept(&ctx, answer) } else { answer })
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut values: Vec<Param> = vec![text(&place.sub_account_id), text(&place.account_id)];
    let status = input.get("status").and_then(Value::as_str);
    let mut clause = if status.is_some() {
        "AND m.status = $3".to_owned()
    } else if input.get("includeRemoved") == Some(&Value::Bool(true)) {
        String::new()
    } else {
        "AND m.status IN ('invited', 'active')".to_owned()
    };
    if let Some(status) = status {
        values.push(text(status));
    }
    if let Some(offer) = input.get("offerId").and_then(Value::as_str) {
        let holders: Vec<String> = entitlements_of(db, &place, &EntitlementFilter { offer_id: Some(offer.to_owned()), unended_only: true, ..EntitlementFilter::default() }).await?.into_iter().map(|e| e.contact_id).collect();
        values.push(Param::array(&holders));
        clause.push_str(&format!(" AND m.contact_id = ANY (${}::uuid[])", values.len()));
    }
    let found = rows(
        db,
        &format!(
            "SELECT m.contact_id, m.status, m.invited_at, m.invited_by, m.joined_at, m.removed_at, m.subject, m.profile, m.permission_version, m.version, m.created_at\n           FROM membership_members m WHERE m.sub_account_id = $1 AND m.account_id = $2 {clause} ORDER BY m.created_at DESC, m.contact_id LIMIT 1000"
        ),
        &values,
    )
    .await?;
    let found: Vec<MemberRow> = found.iter().map(MemberRow::from_row).collect();
    let seen = visible_contacts(&ctx, db, &place, &found.iter().map(|m| m.contact_id.clone()).collect::<Vec<_>>()).await?;
    let mut members = Vec::new();
    for m in found.iter().filter(|m| seen.contains(&m.contact_id)) {
        members.push(out(&ctx, &place, m).await?);
    }
    Ok(json!({ "members": members }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    require_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?;
    let member = live_member(db, &place, &contact_id, false).await?;
    out(&ctx, &place, &member).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let contacts = require_contacts(&ctx, db, &place, &ids_of(&input, "contactIds")).await?;
    let mut removed: Vec<MemberRow> = Vec::new();
    let mut paying: Vec<(String, String, Option<String>)> = Vec::new();
    for contact_id in &contacts {
        let before = member_row(db, &place, contact_id, true).await?;
        let Some(before) = before.filter(|b| is_member(Some(b))) else {
            let name = contact_name(&ctx, &place, contact_id).await?.unwrap_or_else(|| "That Contact".to_owned());
            return Err(ToolError::new(ErrorCode::NotFound, format!("{name} is not a Member of this portal; nothing changed.")).into());
        };
        for held in entitlements_of(db, &place, &EntitlementFilter { contact_ids: Some(vec![contact_id.clone()]), unended_only: true, ..EntitlementFilter::default() }).await? {
            let subscription = match held.surfaces.get("subscriptionId") {
                Some(Value::String(s)) if held.source == "purchase" => Some(s.clone()),
                _ => None,
            };
            if let Some(subscription) = subscription {
                if !paying.iter().any(|(id, _, _)| *id == subscription) {
                    paying.push((subscription, contact_id.clone(), held.offer_id.clone()));
                }
            }
            end_offer(&ctx, db, &place, &held, "removed").await?;
        }
        let after = put_member(
            db,
            &place,
            contact_id,
            at_ms,
            MemberWrite {
                status: "removed".to_owned(),
                invited_at: before.invited_at,
                invited_by: before.invited_by.clone(),
                joined_at: before.joined_at,
                removed_at: Some(at_ms),
                profile: before.profile.clone(),
            },
        )
        .await?;
        log_member(&ctx, Some(&before), &after);
        event(&ctx, MEMBER_REMOVED, Some(("contact", contact_id)), json!({ "contactId": contact_id }));
        removed.push(after);
    }
    let cancel = unique(&ids_of(&input, "cancelSubscriptionIds"));
    for (i, id) in cancel.iter().enumerate() {
        if !paying.iter().any(|(p, _, _)| p == id) {
            return Err(invalid(&format!("cancelSubscriptionIds.{i}"), "That is not a recurring payment of these Members for this portal's Offers; nothing changed.").into());
        }
    }
    for id in &cancel {
        ctx.tools().call("payments.subscriptions.cancel", json!({ "id": id, "at": "now" })).await?.into_result()?;
    }
    let mut members = Vec::new();
    for m in &removed {
        members.push(out(&ctx, &place, m).await?);
    }
    Ok(json!({
        "members": members,
        "subscriptions": paying.iter().map(|(id, contact, offer)| json!({ "id": id, "contactId": contact, "offerId": offer, "cancelled": cancel.contains(id) })).collect::<Vec<_>>(),
    }))
}

fn bulk(kind: SensitiveKind) -> Option<Sensitivity> {
    Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| unique(&ids_of(input, "contactIds")).len() > 20)), ..Sensitivity::always(kind) })
}

pub fn tools() -> Vec<Tool> {
    let invite_tool = record_tool(Tool {
        name: "memberships.members.invite",
        title: "Invite Contacts to the Client Portal",
        description: "Makes Contacts Members of the Sub-account's Client Portal with one invite each: an email (or text) with a single-use sign-in link that works for 7 days, sent once the call is saved. Offers chosen with it (offerIds, each published) are granted at once, so a group, course or page needs no second invite; an invite never opens anything by itself. A Contact needs an email or a phone to sign in. A Contact already a Member is kept as they are (alreadyMembers), with a hint to resend their link; so is a Contact holding the email another Member signs in with, since the portal's sign-in knows a person by their email (that Member is named in alreadyMembers). Inviting more than 20 at once is a bulk send, which an internal agent needs a person's approval for. Undo takes the Members away and stops their links; an email already sent is not recalled.",
        input: z::object([("contactIds", z::array(ID.clone()).min(1).max(1000)), ("offerIds", z::array(ID.clone()).max(20).optional())]),
        output: z::object([("members", z::array(member_out_schema())), ("alreadyMembers", z::array(ID.clone())), ("message", z::string().nullable())]),
        tables: vec!["membership_members", "membership_entitlements"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        sensitive: bulk(SensitiveKind::BulkSend),
        copy: member_data(),
        examples: vec![json!({ "contactIds": [EXAMPLE_ID] }), json!({ "contactIds": [EXAMPLE_ID], "offerIds": [EXAMPLE_ID] })],
        handler: handler(invite),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.members.list",
        title: "List Members",
        description: "The portal's Members (invited and active; removed ones with includeRemoved), newest first, each with when they were invited and joined. Only Contacts the caller's Role shows them are listed.",
        input: z::object([("status", z::enumeration(&["invited", "active", "removed", "deleted"]).optional()), ("includeRemoved", z::boolean().optional()), ("offerId", ID.clone().optional())]),
        output: z::object([("members", z::array(member_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: member_data(),
        examples: vec![json!({}), json!({ "status": "invited" })],
        handler: handler(list),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "memberships.members.get",
        title: "Read a Member",
        description: "One Member of the portal by their Contact: invited or active. A Contact who is not a Member, or was removed, is not found.",
        input: z::object([("contactId", ID.clone())]),
        output: member_out_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: member_data(),
        examples: vec![json!({ "contactId": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let remove_tool = record_tool(Tool {
        name: "memberships.members.remove",
        title: "Remove Members from the Client Portal",
        description: "Removes Members from the portal: their sign-in stops at once, open sessions end and their entitlements are revoked, while the Contact, its payments and its history stay. The answer lists their recurring payments for the portal's Offers (subscriptions); those named in cancelSubscriptionIds (the payments left ticked) are cancelled with the removal, so nothing more is charged, and the rest keep running. Removing more than 20 at once needs a person's approval for an internal agent. A removed Member can be invited again; undo gives back their access and entitlements, charging and refunding nothing, unless the removal cancelled payments, which can only be corrected.",
        input: z::object([("contactIds", z::array(ID.clone()).min(1).max(5000)), ("cancelSubscriptionIds", z::array(ID.clone()).max(5000).optional())]),
        output: z::object([
            ("members", z::array(member_out_schema())),
            ("subscriptions", z::array(z::object([("id", ID.clone()), ("contactId", ID.clone()), ("offerId", ID.clone().nullable()), ("cancelled", z::boolean())]))),
        ]),
        tables: vec!["membership_members", "membership_entitlements", "payments.subscriptions"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Delete },
        ends_access: Some(("journaled", MEMBER_REMOVED)),
        sensitive: bulk(SensitiveKind::BulkDelete),
        includes: vec!["payments.subscriptions.cancel"],
        copy: member_data(),
        examples: vec![json!({ "contactIds": [EXAMPLE_ID] })],
        handler: handler(remove),
        ..Tool::default()
    });
    vec![invite_tool, list_tool, get_tool, remove_tool]
}

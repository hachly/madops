// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::context::{Ctx, NestedCallOptions};
use madops_base_core::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base_core::tool::RoleAction;
use madops_base_schema::{self as z, Schema};
use madops_base_shared::money;
use serde_json::{Value, json};

use crate::access::may_do;
use crate::asked::unseen_ids;
use crate::fields::hidden_keys;
use crate::hooks::{Ahead, Paid, ahead_of};
use crate::kinds::standard_values;
use crate::state::find_records;
use crate::util::{Place, contact_display_name, db_of};

pub const TRASH_DAYS: i64 = 90;

pub const TRASH_PURGE_TOOL: &str = "records.trash.purge";
pub const TRASH_PURGE_EVENT: &str = "records.trash-purge";

const AHEAD_NAMED: usize = 10;
const AHEAD_CANCELLED: usize = 100;
const CANCEL_APPOINTMENT: &str = "calendars.bookings.cancel";

pub fn ahead_choice() -> Schema {
    z::enumeration(&["cancel", "keep"]).optional().describe(
        "For Contacts with coming appointments, which are refused without it: cancel cancels those appointments, tells each person as their Calendar does and refunds what its rules give back; keep leaves these Contacts, and their appointments, as they are.",
    )
}

pub fn ahead_shown() -> Schema {
    z::array(z::string()).optional().describe(
        "With cancel: the appointments as the refusal listed them (its fields' messages), when a person chose from that list. If they, or what would be refunded, have changed since, nothing is cancelled and the new list comes back.",
    )
}

pub async fn asked_ahead(ctx: &Ctx, place: &Place, ids: &[String], path: &str, asked: &Value) -> Result<Vec<Ahead>, Error> {
    let db = db_of(ctx)?;
    let cancel = asked["appointments"] == "cancel";
    if cancel {
        find_records(db, place, ids, true).await?;
    }
    let mut ahead = ahead_of(db, place, ids, ctx.now()).await?;
    if cancel && may_do(ctx, place, "calendars", RoleAction::View).await? && !unseen_ids(ctx, place, &ahead.iter().map(|a| a.id.clone()).collect::<Vec<_>>()).await?.is_empty() {
        return Err(ToolError::invalid("A coming appointment that you can't see stands in the way. Ask someone who sees it to cancel it first.").into());
    }
    let many = ahead.len() > AHEAD_CANCELLED;
    let shown = asked.get("appointmentsShown").filter(|shown| shown.is_array());
    if ahead.is_empty() || asked["appointments"] == "keep" || (cancel && !many && shown.is_none()) {
        return Ok(ahead);
    }
    if !may_do(ctx, place, "calendars", RoleAction::View).await? {
        ahead.iter_mut().for_each(|a| a.words = "a coming appointment".to_owned());
    } else {
        let unseen = unseen_ids(ctx, place, &ahead.iter().map(|a| a.id.clone()).collect::<Vec<_>>()).await?;
        ahead.iter_mut().filter(|a| unseen.contains(&a.id)).for_each(|a| a.words = "a coming appointment".to_owned());
    }
    let hidden = hidden_keys(&[], &ctx.visibility);
    let fields: Vec<String> = ["firstName", "lastName"].into_iter().filter(|key| !hidden.contains(*key)).map(str::to_owned).collect();
    let naming = &ahead[..if many { AHEAD_NAMED } else { ahead.len() }];
    let named: Vec<String> = naming.iter().map(|a| a.record_id.clone()).collect();
    let names = if ids.len() == 1 || fields.is_empty() { Default::default() } else { standard_values(db, place, "contact", &named, &fields, false).await? };
    let mut lines: Vec<String> = Vec::new();
    for a in naming {
        let paid = match &a.paid {
            Some(paid) => money_words(ctx, place, paid).await?,
            None => String::new(),
        };
        lines.push(match names.get(&a.record_id).map(|n| contact_display_name(&json!(n))).filter(|name| !name.is_empty()) {
            Some(name) => format!("{name}: {}{paid}", a.words),
            None => format!("{}{paid}", a.words),
        });
    }
    if cancel && !many && shown == Some(&json!(lines)) {
        return Ok(ahead);
    }
    if many {
        lines.push(format!("And {} more", ahead.len() - AHEAD_NAMED));
    }
    let listed = lines.join("; ");
    if cancel && many {
        return Err(ToolError::new(ErrorCode::InvalidInput, format!("{} appointments are still to come, more than the {AHEAD_CANCELLED} that can be cancelled at once: choose fewer Contacts, or {path} \"keep\". {listed}", ahead.len())).into());
    }
    let message = format!("Nothing was moved: appointments are still to come. {listed}. Choose with {path}: \"cancel\" cancels them, tells each person as their Calendar does and refunds what its rules give back; \"keep\" leaves these Contacts and their appointments as they are.");
    Err(ToolError::new(ErrorCode::InvalidInput, message).with_fields(lines.into_iter().map(|line| FieldProblem::new(path, line)).collect()).into())
}

async fn money_words(ctx: &Ctx, place: &Place, paid: &Paid) -> Result<String, Error> {
    let amount = |micros: i64| money::format(micros, &paid.currency);
    let sees = may_do(ctx, place, "payments", RoleAction::View).await?;
    if paid.back_micros <= 0 {
        let kept = if sees { amount(paid.kept_micros) } else { "what was paid".to_owned() };
        return Ok(format!(", {kept} is not refunded"));
    }
    let unseen = format!(", {} is due back", if paid.whole && paid.stay_ids.is_empty() { "what was paid" } else { "part of what was paid" });
    if !sees {
        return Ok(unseen);
    }
    let mut left = if paid.whole { i64::MAX } else { paid.back_micros };
    let (mut back, mut by_hand, mut fee, mut unfound, mut stays) = (0, 0, false, paid.micros, paid.kept_micros - paid.back_micros);
    let micros = |payment: &Value, key: &str| payment[key]["amountMicros"].as_i64().unwrap_or(0);
    for id in paid.payment_ids.iter().rev() {
        let Some(payment) = ctx.tools().call("payments.payments.get", json!({ "id": id })).await?.answered_or(&[ErrorCode::Forbidden, ErrorCode::NotFound])? else {
            return Ok(unseen);
        };
        unfound -= micros(&payment, "amount");
        if paid.stay_ids.contains(id) {
            stays += micros(&payment, "refundable");
            continue;
        }
        let some = micros(&payment, "refundable").min(left);
        if payment["byHand"] == true {
            by_hand += some;
        } else {
            back += some;
            left -= some;
            fee |= some > 0 && micros(&payment, "fee") > micros(&payment, "feeRefunded");
        }
    }
    let unfound = if paid.whole { unfound.max(0) } else { 0 };
    if !paid.whole {
        by_hand = by_hand.min(left);
    }
    let mut words = String::new();
    if back > 0 {
        let goes = if !paid.promised && may_do(ctx, place, "payments", RoleAction::Refund).await? { "goes back" } else { "is due back, for someone who may refund to send" };
        words += &format!(", {}{} {goes}", amount(back), if fee { " with its processing fee" } else { "" });
    }
    if by_hand > 0 {
        words += &format!(", hand back {}: it was not paid by card", amount(by_hand));
    }
    if unfound > 0 {
        words += &format!(", refund {} in Payments", amount(unfound));
    }
    if !words.is_empty() && stays > 0 {
        words += &format!(", {} is not refunded", amount(stays));
    }
    Ok(if words.is_empty() { ", nothing is left to refund".to_owned() } else { words })
}

pub async fn cancel_ahead(ctx: &Ctx, ahead: &[Ahead]) -> Result<(), Error> {
    for a in ahead {
        ctx.tools().call_with(CANCEL_APPOINTMENT, json!({ "id": a.id }), NestedCallOptions { key: Some(format!("cancel-{}", a.id)), as_of: Some(a.at), ..NestedCallOptions::default() }).await?.into_result()?;
    }
    Ok(())
}

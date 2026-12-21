// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::schemas::json_param;
use madops_base::record::util::{EXAMPLE_ID, PRINCIPALS, record_data};
use madops_base::record::{forbidden, invalid};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::businesses::business_of;
use crate::channels::channel_kind;
use crate::check::{Facts, Planned, decide};
use crate::contacts::{ADDRESSES, ADDRESSES_MANY, ContactInfo, Dest, HOLDERS, check_destination, check_destination_kind, contact_of, holders_dnd, holds_destination, primary_for};
use crate::deps::deps_of;
use crate::ledger::{entries_for, entries_for_many, hash_of, person_match};
use crate::schemas::{decision, destination, id, instant, purpose};
use crate::scope::{db_of, sub_of};
use crate::settings::{load_scope, value_of};

fn checkers() -> Vec<PrincipalKind> {
    PRINCIPALS.iter().copied().chain([PrincipalKind::LiveAiAgent, PrincipalKind::WorkflowAiStep]).collect()
}

fn senders() -> Vec<PrincipalKind> {
    checkers().into_iter().chain([PrincipalKind::Provider, PrincipalKind::Visitor]).collect()
}

fn check_input() -> z::Schema {
    z::object([
        ("contactId", id().optional()),
        ("destination", json_param(destination()).optional()),
        ("channel", channel_kind()),
        ("purpose", purpose()),
        ("at", instant().optional()),
    ])
}

fn planned_at(ctx: &Ctx, input: &Value) -> i64 {
    match input.get("at").and_then(Value::as_str) {
        None => ctx.now(),
        Some(at) => madops_base::js::date_parse(at).unwrap_or(0),
    }
}

async fn decide_for(input: Value, ctx: Ctx, leaving: bool) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let contact_id = input.get("contactId").and_then(Value::as_str);
    let given = input.get("destination").and_then(Dest::of);
    let channel = input.get("channel").and_then(Value::as_str).unwrap_or_default();
    let purpose = input.get("purpose").and_then(Value::as_str).unwrap_or_default();
    if contact_id.is_none() && given.is_none() {
        return Err(invalid("contactId", "Name the Contact, or the destination alone for a send to an address no Contact holds.").into());
    }
    let visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
    if visitor && contact_id.is_some() {
        return Err(forbidden("A recipient’s page checks its own address, not a Contact.", None).into());
    }
    let named = match contact_id {
        None => None,
        Some(id) => Some(contact_of(&ctx, id, ADDRESSES).await?),
    };
    let contact = match (&named, &given) {
        (Some(named), Some(given)) if leaving && !holds_destination(named, given) => None,
        _ => named,
    };
    let at = planned_at(&ctx, &input);
    let destination = given.clone().or_else(|| contact.as_ref().and_then(|c| primary_for(c, Some(channel))));
    if let Some(given) = &given {
        match &contact {
            Some(contact) => check_destination(contact, given, Some(channel), "destination")?,
            None => check_destination_kind(given, Some(channel), "destination")?,
        }
    }
    let hash = destination.as_ref().map(|d| hash_of(&deps.hash_key, d));
    let business = business_of(db, &place.account_id, &place.sub_account_id).await?;
    let until = iso_ms(at);
    let entries = if business.stored {
        let found = person_match(&deps.hash_key, contact.as_ref(), destination.as_ref(), contact.as_ref().map(|c| c.id.clone()));
        entries_for(db, &place.account_id, &business.id, &found, Some(&until)).await?
    } else {
        Vec::new()
    };
    let settings = load_scope(db, &place.scope(), false).await?;
    let holders = match (&contact, &destination) {
        (None, Some(destination)) if !visitor => holders_dnd(&ctx, destination).await?,
        _ => Vec::new(),
    };
    let facts = Facts {
        business: &business,
        contact: contact.as_ref(),
        holders_dnd: &holders,
        destination: destination.as_ref(),
        hash: hash.as_deref(),
        entries: &entries,
        informational_span: value_of(&settings, "informationalOptOutsSpanChannels") == Value::Bool(true),
    };
    Ok(decide(&facts, &Planned { channel, purpose, at }))
}

async fn many(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let channel = input.get("channel").and_then(Value::as_str).unwrap_or_default();
    let purpose = input.get("purpose").and_then(Value::as_str).unwrap_or_default();
    let read = ctx.tools().call(ADDRESSES_MANY, json!({ "ids": input.get("contactIds").cloned().unwrap_or(Value::Null) })).await?.into_result()?;
    let contacts: Vec<ContactInfo> = read.get("contacts").and_then(Value::as_array).map_or_else(Vec::new, |list| list.iter().map(ContactInfo::of).collect());
    let at = planned_at(&ctx, &input);
    let business = business_of(db, &place.account_id, &place.sub_account_id).await?;
    let settings = load_scope(db, &place.scope(), false).await?;
    let span = value_of(&settings, "informationalOptOutsSpanChannels") == Value::Bool(true);
    let destinations: Vec<Option<Dest>> = contacts.iter().map(|c| primary_for(c, Some(channel))).collect();
    let entries = if business.stored {
        let matches: Vec<_> = contacts.iter().zip(&destinations).map(|(c, d)| person_match(&deps.hash_key, Some(c), d.as_ref(), Some(c.id.clone()))).collect();
        entries_for_many(db, &place.account_id, &business.id, &matches, Some(&iso_ms(at))).await?
    } else {
        contacts.iter().map(|_| Vec::new()).collect()
    };
    let mut decisions = Vec::new();
    for (i, contact) in contacts.iter().enumerate() {
        let destination = destinations[i].as_ref();
        let hash = destination.map(|d| hash_of(&deps.hash_key, d));
        let facts = Facts {
            business: &business,
            contact: Some(contact),
            holders_dnd: &[],
            destination,
            hash: hash.as_deref(),
            entries: entries.get(i).map_or(&[], Vec::as_slice),
            informational_span: span,
        };
        let mut out = json!({ "contactId": contact.id });
        if let (Value::Object(out), Value::Object(decided)) = (&mut out, decide(&facts, &Planned { channel, purpose, at })) {
            out.extend(decided);
        }
        decisions.push(out);
    }
    Ok(json!({ "decisions": decisions }))
}

fn common(tool: Tool) -> Tool {
    Tool {
        scope: ToolScope::SubAccount,
        action_class: ActionClass::Read,
        undo: UndoRule::none("Reads change nothing."),
        permission: Permission { module: "contacts", action: RoleAction::View },
        copy: record_data(),
        ..tool
    }
}

pub fn tools() -> Vec<Tool> {
    vec![
        common(Tool {
            name: "consent.check",
            title: "Check a send against consent",
            description: "Whether a planned message or call to a Contact, or to a destination alone (an address no Contact holds), may go at a time (now when absent), and why not. Only Do Not Disturb on the Contact, the person’s opt-out (STOP, an unsubscribe, a complaint) and the carrier’s block after STOP stop it; nothing needs to be on file. A blocked send names the rule and how it is lifted. Nothing is sent.",
            input: check_input(),
            output: decision(),
            principals: senders(),
            includes: vec![ADDRESSES, HOLDERS],
            examples: vec![
                json!({ "contactId": EXAMPLE_ID, "channel": "sms", "purpose": "marketing" }),
                json!({ "contactId": EXAMPLE_ID, "channel": "call", "purpose": "informational:appointments" }),
            ],
            handler: handler(|input, ctx| decide_for(input, ctx, false)),
            ..Tool::default()
        }),
        common(Tool {
            name: "consent.dispatch.check",
            title: "Check a queued send against consent as it leaves",
            description: "For the dispatcher only: consent.check for a queued message right before it goes to its provider, by its destination and, when it names one, its Contact as the Contact is now. Nothing is sent.",
            input: check_input().extend([("destination", json_param(destination()))]),
            output: decision(),
            principals: vec![PrincipalKind::System],
            platform_calls: vec![ADDRESSES, HOLDERS],
            examples: vec![
                json!({ "destination": { "phone": "+12025550143" }, "channel": "sms", "purpose": "marketing" }),
                json!({ "destination": { "phone": "+12025550143" }, "contactId": EXAMPLE_ID, "channel": "sms", "purpose": "marketing" }),
            ],
            handler: handler(|input, ctx| decide_for(input, ctx, true)),
            ..Tool::default()
        }),
        common(Tool {
            name: "consent.check.many",
            title: "Check a send to many Contacts against consent",
            description: "consent.check for up to 1,000 Contacts at once, by each one's own primary address for the Channel: whether the planned message or call may go to each at a time (now when absent), and why not. A Contact the caller may not see, or in the trash, is left out of the answer. Nothing is sent.",
            input: z::object([("contactIds", z::array(id()).min(1).max(1000)), ("channel", channel_kind()), ("purpose", purpose()), ("at", instant().optional())]),
            output: z::object([("decisions", z::array(decision().extend([("contactId", id())])))]),
            principals: checkers(),
            includes: vec![ADDRESSES_MANY],
            examples: vec![json!({ "contactIds": [EXAMPLE_ID], "channel": "email", "purpose": "marketing" })],
            handler: handler(many),
            ..Tool::default()
        }),
    ]
}

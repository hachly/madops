// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::iso_ms;
use madops_base::record::schemas::json_param;
use madops_base::record::util::{EXAMPLE_ID, PRINCIPALS, record_data};
use madops_base::record::{forbidden, invalid, not_found, place_zone, rows, text};
use madops_base::shared::hidden_addresses::{hidden_addresses, hides_any};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};
use std::collections::HashSet;

use crate::businesses::business_of;
use crate::channels::{Reach, channel_kind, channel_of, channels_reaching};
use crate::check::{Facts, Planned, Refused, decide, refusal_of};
use crate::contacts::{ADDRESSES, ADDRESSES_MANY, ContactInfo, Dest, HOLDERS, check_destination, check_destination_kind, contact_of, destinations_of, holders_dnd, holds_destination, primary_for};
use crate::deps::deps_of;
use crate::ledger::{ENTRY_KIND, EntryRow, entries_for, entries_for_many, hash_of, person_match, undoable};
use crate::schemas::{decision, destination, id, instant, purpose};
use crate::scope::{db_of, read_destination, sub_of};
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
        ("ai", z::boolean().optional()),
        ("trashed", z::boolean().optional().describe("The system's own word that this goes to a Contact in the trash all the same.")),
        ("ownOnly", z::boolean().optional().describe("The system's own word that this is no offer, such as a call passed on to somebody: a no given at another address does not stop it. Read only from another tool.")),
        ("noMessage", z::boolean().optional().describe("The system's own word that nothing is sent to them, such as a sale told to an ad network: a carrier's block does not answer for what they said. Read only from another tool.")),
    ])
}

fn planned_at(ctx: &Ctx, input: &Value) -> i64 {
    match input.get("at").and_then(Value::as_str) {
        None => ctx.now(),
        Some(at) => madops_base::js::date_parse(at).unwrap_or(0),
    }
}

async fn decide_for(mut input: Value, ctx: Ctx, leaving: bool) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    read_destination(db, &place, &mut input).await?;
    let contact_id = input.get("contactId").and_then(Value::as_str);
    let given = input.get("destination").and_then(Dest::of);
    let channel = input.get("channel").and_then(Value::as_str).unwrap_or_default();
    let purpose = input.get("purpose").and_then(Value::as_str).unwrap_or_default();
    if contact_id.is_none() && given.is_none() {
        return Err(invalid("contactId", "Name the Contact, or the destination alone for a send to an address no Contact holds.").into());
    }
    let visitor = matches!(ctx.tenant.principal.kind, PrincipalKind::Visitor | PrincipalKind::Member);
    if ctx.tenant.principal.kind == PrincipalKind::Member && ctx.via.is_empty() {
        return Err(not_found().into());
    }
    if visitor && contact_id.is_some() {
        return Err(forbidden("A recipient’s page checks its own address, not a Contact.", None).into());
    }
    let named = match contact_id {
        None => None,
        Some(id) => Some(contact_of(&ctx, id, ADDRESSES, input["trashed"] == true).await?),
    };
    let contact = match (&named, &given) {
        (Some(named), Some(given)) if (leaving || given.is_chat()) && !holds_destination(named, given) => None,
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
    let mut entries = if business.stored {
        let found = person_match(&deps.hash_key, contact.as_ref(), destination.as_ref(), contact.as_ref().map(|c| c.id.clone()));
        entries_for(db, &place.account_id, &business.id, &found, Some(&until)).await?
    } else {
        Vec::new()
    };
    if input["ownOnly"] == true && !ctx.via.is_empty() {
        entries.retain(|e| !e.elsewhere);
    }
    if input["noMessage"] == true && !ctx.via.is_empty() {
        entries.retain(|e| e.kind != "carrier-block");
    }
    let zone = if entries.is_empty() { "UTC".to_owned() } else { place_zone(db, &place.place()).await? };
    let settings = load_scope(db, &place.scope(), false).await?;
    let holders = match (&contact, &destination) {
        (None, Some(destination)) if !visitor => holders_dnd(&ctx, destination).await?,
        _ => Vec::new(),
    };
    let facts = Facts {
        sub_account_id: &place.sub_account_id,
        business: &business,
        contact: contact.as_ref(),
        holders_dnd: &holders,
        destination: destination.as_ref(),
        hash: hash.as_deref(),
        entries: &entries,
        informational_span: value_of(&settings, "informationalOptOutsSpanChannels") == Value::Bool(true),
        zone: &zone,
    };
    Ok(decide(&facts, &Planned { channel, purpose, at, ai: input.get("ai").and_then(Value::as_bool).unwrap_or_else(|| ctx.written_by_ai()) }))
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
    let zone = if entries.iter().all(Vec::is_empty) { "UTC".to_owned() } else { place_zone(db, &place.place()).await? };
    let mut decisions = Vec::new();
    for (i, contact) in contacts.iter().enumerate() {
        let destination = destinations[i].as_ref();
        let hash = destination.map(|d| hash_of(&deps.hash_key, d));
        let facts = Facts {
            sub_account_id: &place.sub_account_id,
            business: &business,
            contact: Some(contact),
            holders_dnd: &[],
            destination,
            hash: hash.as_deref(),
            entries: entries.get(i).map_or(&[], Vec::as_slice),
            informational_span: span,
            zone: &zone,
        };
        let mut out = json!({ "contactId": contact.id });
        if let (Value::Object(out), Value::Object(decided)) = (&mut out, decide(&facts, &Planned { channel, purpose, at, ai: input.get("ai").and_then(Value::as_bool).unwrap_or_else(|| ctx.written_by_ai()) })) {
            out.extend(decided);
        }
        decisions.push(out);
    }
    Ok(json!({ "decisions": decisions }))
}

const SERVICE: &str = "informational:any-other";
const AD_TRACKING: &str = "informational:ad-tracking";

async fn blocks(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let contact = contact_of(&ctx, input["contactId"].as_str().unwrap_or_default(), ADDRESSES, false).await?;
    let business = business_of(db, &place.account_id, &place.sub_account_id).await?;
    let settings = load_scope(db, &place.scope(), false).await?;
    let span = value_of(&settings, "informationalOptOutsSpanChannels") == Value::Bool(true);
    let destinations: Vec<Dest> = destinations_of(&contact, None).into_iter().collect::<IndexSet<_>>().into_iter().collect();
    let entries = if business.stored {
        let matches: Vec<_> = destinations.iter().map(|d| person_match(&deps.hash_key, Some(&contact), Some(d), Some(contact.id.clone()))).collect();
        entries_for_many(db, &place.account_id, &business.id, &matches, Some(&iso_ms(ctx.now()))).await?
    } else {
        destinations.iter().map(|_| Vec::new()).collect()
    };
    let hidden = hidden_addresses(&ctx.visibility.hidden_fields);
    let hides = |field: &str| ctx.visibility.hidden_fields.iter().any(|f| f == field);
    let mut reached: IndexMap<String, usize> = IndexMap::new();
    let mut found: IndexMap<(String, &str, Option<String>, bool, Vec<&str>), Block<'_>> = IndexMap::new();
    let hashes: Vec<String> = destinations.iter().map(|d| hash_of(&deps.hash_key, d)).collect();
    for ((destination, hash), entries) in destinations.iter().zip(&hashes).zip(&entries) {
        let facts = Facts { sub_account_id: &place.sub_account_id, business: &business, contact: Some(&contact), holders_dnd: &[], destination: Some(destination), hash: Some(hash), entries, informational_span: span, zone: "UTC" };
        let mut channels: IndexSet<String> = match destination {
            Dest::Handle { channel, .. } => vec![channel.clone()],
            Dest::Phone(_) => channels_reaching(Reach::Phone),
            Dest::Email(_) => channels_reaching(Reach::Email),
        }
        .into_iter()
        .collect();
        channels.extend(entries.iter().filter_map(|e| e.channel.as_deref()).filter(|c| channel_of(c).reach == Reach::Handle && !matches!(destination, Dest::Handle { .. })).map(str::to_owned));
        let purposes: IndexSet<&str> = ["marketing", SERVICE].into_iter().chain(entries.iter().filter_map(|e| e.purpose.as_deref())).collect();
        for channel in channels {
            *reached.entry(channel.clone()).or_default() += 1;
            let mut here: IndexMap<_, (_, Vec<&str>)> = IndexMap::new();
            for purpose in &purposes {
                let stopped = |ai| refusal_of(&facts, &Planned { channel: &channel, purpose, at: ctx.now(), ai });
                let any = stopped(false);
                let only_ai = stopped(true).filter(|ai| any.as_ref().is_none_or(|any| any.rule != ai.rule));
                for (ai, refused) in [(false, any), (true, only_ai)] {
                    let counts = |r: &Refused<'_>| *purpose != AD_TRACKING || r.entry.is_some_and(|e| e.purpose.as_deref() == Some(AD_TRACKING));
                    let Some(refused) = refused.filter(|r| (r.rule != "dnd" || !hides("dnd")) && counts(r)) else { continue };
                    here.entry((refused.rule, refused.entry.map(|e| e.act().to_owned()), ai)).or_insert_with(|| (refused, Vec::new())).1.push(purpose);
                }
            }
            for ((rule, entry, ai), (refused, stopped)) in here {
                let every = purposes.iter().all(|p| *p == AD_TRACKING || stopped.contains(p));
                let part = if every { Vec::new() } else { stopped.clone() };
                let block = found.entry((channel.clone(), rule, entry, ai, part)).or_insert_with(|| Block { entry: refused.entry, since: refused.since, purposes: IndexSet::new(), at: IndexSet::new() });
                block.purposes.extend(stopped.into_iter().map(str::to_owned));
                block.at.insert(destination.clone());
            }
        }
    }
    let may_undo: HashSet<String> = if found.values().any(|b| b.entry.is_some()) {
        undoable(db, &place, &business.id, &deps.hash_key, &contact).await?.iter().map(|e| e.act().to_owned()).collect()
    } else {
        HashSet::new()
    };
    let written: Vec<&str> = found.values().filter_map(|b| b.entry).filter(|e| e.source == "import").map(|e| e.act()).collect();
    let undoable: HashSet<String> = if written.is_empty() {
        HashSet::new()
    } else {
        rows(
            db,
            "SELECT DISTINCT l.record_id::text AS id FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
             WHERE l.account_id = $1 AND l.sub_account_id = $2 AND l.record_kind = $3 AND l.record_id = ANY ($4::uuid[])
               AND e.action = 'contacts.import.start' AND e.undo_of IS NULL AND NOT public.activity_undone(e.account_id, e.id)",
            &[text(&place.account_id), text(&place.sub_account_id), text(ENTRY_KIND), Param::array(&written)],
        )
        .await?
        .iter()
        .map(|row| row.string("id"))
        .collect()
    };
    let out: Vec<Value> = found
        .into_iter()
        .map(|((channel, rule, _, ai_only, part), block)| {
            let entry = block.entry;
            let some = block.at.len() < reached[&channel];
            let shown = |d: &Dest| match d {
                Dest::Phone(phone) => (!hidden.phone).then(|| phone.clone()),
                Dest::Email(email) => (!hidden.email).then(|| email.clone()),
                Dest::Handle { value, .. } => (!hides("handles")).then(|| value.clone()),
            };
            json!({
                "channel": channel,
                "rule": rule,
                "purposes": block.purposes,
                "every": part.is_empty(),
                "aiOnly": ai_only,
                "onlyAt": some.then(|| block.at.iter().filter_map(shown).collect::<Vec<_>>()),
                "source": entry.map(|e| &e.source),
                "since": block.since.map(iso_ms),
                "file": entry.filter(|e| e.source == "import" && e.recorded_in.as_deref() == Some(place.sub_account_id.as_str()) && e.contact_id.as_deref() == Some(contact.id.as_str()) && !hides_any(&hidden)).and_then(|e| e.note.as_deref()),
                "undo": entry.map(EntryRow::act).filter(|act| may_undo.contains(*act)),
                "undoLifts": entry.is_some_and(|e| undoable.contains(e.act())),
            })
        })
        .collect();
    Ok(json!({ "blocks": out }))
}

struct Block<'a> {
    entry: Option<&'a EntryRow>,
    since: Option<i64>,
    purposes: IndexSet<String>,
    at: IndexSet<Dest>,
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
            name: "consent.blocks.list",
            title: "What stops messages to a Contact",
            description: "Every opt-out, carrier block and Do Not Disturb that stops messages or calls to a Contact now, by the same rule that refuses the sends (consent.check); what email stops by itself, such as a bounced address or the topics they chose, is not in it: per Channel the rule (carrier-opt-out, opt-out or dnd), which Purposes it stops (every: marketing and all service messages; informational:any-other stands for those no opt-out names), whether it stops only what an AI writes (aiOnly), how and since when the person opted out, and onlyAt: the addresses, where it does not hold for all the Contact has there. An opt-out that a file brought names the file and what it said; undo is the entryId to give consent.opt-outs.undo when the person asks to hear from you again (null when only the person lifts it); undoLifts says that undoing that import takes it back.",
            input: z::object([("contactId", id())]),
            output: z::object([(
                "blocks",
                z::array(z::object([
                    ("channel", z::string()),
                    ("rule", z::string()),
                    ("purposes", z::array(purpose())),
                    ("every", z::boolean()),
                    ("aiOnly", z::boolean()),
                    ("onlyAt", z::array(z::string()).nullable()),
                    ("source", z::string().nullable()),
                    ("since", instant().nullable()),
                    ("file", z::string().nullable()),
                    ("undo", id().nullable()),
                    ("undoLifts", z::boolean()),
                ])),
            )]),
            principals: checkers(),
            includes: vec![ADDRESSES],
            examples: vec![json!({ "contactId": EXAMPLE_ID })],
            handler: handler(blocks),
            ..Tool::default()
        }),
        common(Tool {
            name: "consent.check",
            title: "Check a send against consent",
            description: "Whether a planned message or call to a Contact, or to a destination alone (an address no Contact holds), may go at a time (now when absent), and why not. Only Do Not Disturb on the Contact, the person’s opt-out (STOP, an unsubscribe, a complaint) and the carrier’s block after STOP stop it; nothing needs to be on file. What an AI agent writes (ai: true, and whatever an agent sends itself) is also stopped, whatever its Purpose, from the person’s STOP on the Channel until they send START. A blocked send names the rule and how it is lifted. Nothing is sent.",
            input: check_input(),
            output: decision(),
            principals: senders().into_iter().chain([PrincipalKind::Member]).collect(),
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
            input: z::object([("contactIds", z::array(id()).min(1).max(1000)), ("channel", channel_kind()), ("purpose", purpose()), ("at", instant().optional()), ("ai", z::boolean().optional())]),
            output: z::object([("decisions", z::array(decision().extend([("contactId", id())])))]),
            principals: checkers(),
            includes: vec![ADDRESSES_MANY],
            examples: vec![json!({ "contactIds": [EXAMPLE_ID], "channel": "email", "purpose": "marketing" })],
            handler: handler(many),
            ..Tool::default()
        }),
    ]
}

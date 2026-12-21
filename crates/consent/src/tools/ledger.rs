// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexSet;
use madops_base::json::iso_ms;
use madops_base::record::attachments::{CreatedBy, RecordFile, add_record_file};
use madops_base::record::hooks::seen_ids;
use madops_base::record::schemas::json_param;
use madops_base::record::state::{find_records, hold_records};
use madops_base::record::util::{EXAMPLE_ID, PRINCIPALS, record_data};
use madops_base::record::{forbidden, invalid, json_object};
use madops_base::shared::hidden_addresses::hidden_addresses;
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::businesses::{Business, business_of, stored_business_of};
use crate::channels::{channel_kind, channel_of, same_channel};
use crate::contacts::{ContactInfo, Dest, check_destination, check_destination_kind, contact_of, destinations_of, primary_for, require_contact, was_erased};
use crate::deps::{Deps, deps_of};
use crate::ledger::{
    Asked, CHANNEL_HANDLERS, CONFIRMATION_REQUESTED, ENTRY_KIND, EntryRow, LedgerSight, Match, NewEntry, append_entry, carrier_block, confirm_entry, confirmation_subject,
    contact_entries, entries_for, entry_out, entry_seen, hash_of, is_own_act, is_written, load_entry, no_evidence, person_match, standing_withdrawal, state_seen, states_of,
    withdrawal_covers,
};
use crate::schemas::{consent_state, destination, evidence_input, id, instant, ledger_entry, page_input, purpose, time_zone};
use crate::scope::{SubPlace, db_of, page_of, principal_of, sub_of};
use crate::settings::{load_scope, value_of};
use crate::words::{ReplyMeaning, email_meaning, own_words, reply_meaning, starts_with_opt_out};

const DND_BY_PERSON: &str = "contacts.dnd.by-person";
const OPTED_OUT: [&str; 3] = ["keyword", "unsubscribe-link", "import"];
const IMPORTED: &str = "import";
const DND_GROUPS: [&str; 5] = ["sms", "email", "calls", "whatsapp", "social"];
const VISITOR_METHODS: [&str; 2] = ["unsubscribe-link", "preferences"];
const VISITOR_CALLERS: [&str; 2] = ["email.unsubscribe", "email.preferences.update"];
const WORDS_KEPT: i64 = 160;

fn readers() -> Vec<PrincipalKind> {
    PRINCIPALS.iter().copied().chain([PrincipalKind::LiveAiAgent, PrincipalKind::WorkflowAiStep]).collect()
}

fn recorders() -> Vec<PrincipalKind> {
    vec![PrincipalKind::User, PrincipalKind::Workflow, PrincipalKind::App, PrincipalKind::Import, PrincipalKind::Provider, PrincipalKind::Visitor, PrincipalKind::LiveAiAgent]
}

fn withdrawers() -> Vec<PrincipalKind> {
    readers().into_iter().chain([PrincipalKind::Import, PrincipalKind::Provider, PrincipalKind::Visitor]).collect()
}

fn channel_handlers() -> Vec<PrincipalKind> {
    vec![PrincipalKind::Provider, PrincipalKind::App]
}

fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn owned(input: &Value, key: &str) -> Option<String> {
    str_of(input, key).map(str::to_owned)
}

fn time_zone_of(contact: Option<&ContactInfo>, given: Option<&str>) -> String {
    given.map(str::to_owned).or_else(|| contact.and_then(|c| c.time_zone.clone())).unwrap_or_else(|| "UTC".to_owned())
}

fn at_of(given: Option<&str>, now: i64) -> Result<String, ToolError> {
    let Some(given) = given else { return Ok(iso_ms(now)) };
    let at = madops_base::js::date_parse(given).unwrap_or(0);
    if at > now + 1000 {
        return Err(invalid("at", "The time it happened cannot be in the future."));
    }
    Ok(iso_ms(at))
}

async fn informational_span(db: &Db, place: &SubPlace) -> Result<bool, Error> {
    Ok(value_of(&load_scope(db, &place.scope(), false).await?, "informationalOptOutsSpanChannels") == Value::Bool(true))
}

fn double_opt_in_setting(channel: &str) -> Option<&'static str> {
    match channel {
        "sms" | "mms" => Some("doubleOptIn.sms"),
        "email" => Some("doubleOptIn.email"),
        "whatsapp" => Some("doubleOptIn.whatsapp"),
        _ => None,
    }
}

fn log_entry(ctx: &Ctx, row: &NewEntry) {
    let after = json!({ "kind": row.kind, "sendingBusinessId": row.sending_business_id, "contactId": row.contact_id, "channel": row.channel, "purpose": row.purpose, "source": row.source, "at": row.at });
    ctx.activity.change(ChangeLine::new(ENTRY_KIND, &row.id, None, Some(json_object(&after)), None, 1));
}

fn event(type_: &str, contact_id: Option<&str>, data: Value) -> BusinessEventInput {
    let mut event = BusinessEventInput::new(type_, json_object(&data));
    if let Some(contact_id) = contact_id.filter(|c| !c.is_empty()) {
        event.record_kind = Some("contact".to_owned());
        event.record_id = Some(contact_id.to_owned());
    }
    event
}

async fn contact_for(ctx: &Ctx, db: &Db, place: &SubPlace, id: &str, destination_given: bool) -> Result<Option<ContactInfo>, Error> {
    if ctx.tenant.principal.kind == PrincipalKind::Provider && destination_given {
        require_contact(ctx, db, place, id).await?;
        return Ok(None);
    }
    Ok(Some(contact_of(ctx, id, "contacts.get").await?))
}

async fn ledger_sight(ctx: &Ctx, db: &Db, place: &SubPlace, contact_ids: impl Iterator<Item = Option<String>>) -> Result<LedgerSight, Error> {
    let ids: IndexSet<String> = contact_ids.flatten().collect();
    let ids: Vec<String> = ids.into_iter().collect();
    let contacts: Vec<_> = find_records(db, &place.place(), &ids, false).await?.into_values().filter(|r| r.kind == "contact").collect();
    Ok(LedgerSight { hidden: hidden_addresses(&ctx.visibility.hidden_fields), seen: seen_ids(ctx, &place.place(), &contacts).await? })
}

fn contact_id_in(value: &Value) -> Option<String> {
    value.get("contactId").and_then(Value::as_str).map(str::to_owned)
}

async fn as_seen(ctx: &Ctx, db: &Db, place: &SubPlace, entries: Vec<Value>, states: Vec<Value>) -> Result<(Vec<Value>, Vec<Value>), Error> {
    let sight = ledger_sight(ctx, db, place, entries.iter().chain(states.iter()).map(contact_id_in)).await?;
    Ok((entries.iter().map(|e| entry_seen(e, &sight)).collect(), states.iter().map(|s| state_seen(s, &sight)).collect()))
}

async fn entry_as_seen(ctx: &Ctx, db: &Db, place: &SubPlace, entry: Value) -> Result<Value, Error> {
    as_seen(ctx, db, place, vec![entry], Vec::new()).await?.0.into_iter().next().ok_or_else(|| Error::other("an entry was lost on its way out"))
}

pub async fn read_back(db: &Db, account_id: &str, id: &str) -> Result<EntryRow, Error> {
    load_entry(db, account_id, id).await?.ok_or_else(|| Error::other(format!("the entry {id} was not kept")))
}

struct Withdrawal {
    kind: &'static str,
    destination: Dest,
    contact_id: Option<String>,
    channel: Option<String>,
    purpose: Option<String>,
    method: String,
    words: Option<String>,
    note: Option<String>,
    at: String,
    time_zone: String,
}

fn kept_words(channel: Option<&str>, words: Option<&str>) -> Option<String> {
    let words = words?;
    let said = if channel.is_some_and(|c| same_channel(c, "email")) { own_words(words) } else { words.to_owned() };
    Some(js::slice(&said, 0, Some(WORDS_KEPT)))
}

enum Added {
    Standing(EntryRow),
    New { entry: Box<NewEntry>, hash: String, business: Business },
}

async fn add_withdrawal(deps: &Deps, ctx: &Ctx, db: &Db, place: &SubPlace, w: Withdrawal) -> Result<Added, Error> {
    let hash = hash_of(&deps.hash_key, &w.destination);
    let business = stored_business_of(db, &place.account_id, &place.sub_account_id).await?;
    if w.kind == "carrier-block" {
        let entries = entries_for(db, &place.account_id, &business.id, &Match { hashes: vec![hash.clone()], contact_id: None }, None).await?;
        if let Some(standing) = carrier_block(&entries, &hash) {
            ctx.activity.event(event("consent.kept", None, json!({ "entryId": standing.id, "kind": w.kind, "sendingBusinessId": business.id })));
            return Ok(Added::Standing(standing.clone()));
        }
    }
    let principal = principal_of(ctx);
    let entry = NewEntry {
        id: new_id(),
        account_id: place.account_id.clone(),
        sending_business_id: business.id.clone(),
        recorded_in: Some(place.sub_account_id.clone()),
        contact_id: w.contact_id,
        kind: w.kind.to_owned(),
        destination: w.destination,
        hash: hash.clone(),
        channel: w.channel.clone(),
        purpose: w.purpose,
        written: false,
        awaiting_confirmation: false,
        source: w.method,
        wording: None,
        wording_version: None,
        words: kept_words(w.channel.as_deref(), w.words.as_deref()),
        evidence: json!({}),
        note: w.note,
        at: w.at,
        time_zone: w.time_zone,
        recorded_by: (principal["kind"].as_str().unwrap_or_default().to_owned(), principal["id"].as_str().unwrap_or_default().to_owned()),
        copy_of: None,
    };
    append_entry(db, &entry).await?;
    log_entry(ctx, &entry);
    Ok(Added::New { entry: Box::new(entry), hash, business })
}

fn journaled(e: &NewEntry) -> Value {
    json!({
        "id": e.id,
        "sendingBusinessId": e.sending_business_id,
        "recordedIn": e.recorded_in,
        "contactId": e.contact_id,
        "kind": e.kind,
        "destinationHash": e.hash,
        "channel": e.channel,
        "purpose": e.purpose,
        "source": e.source,
        "at": e.at,
        "timeZone": e.time_zone,
        "recordedByKind": e.recorded_by.0,
        "recordedById": e.recorded_by.1,
        "copyOf": e.copy_of,
    })
}

async fn nested(ctx: &Ctx, tool: &str, input: Value) -> Result<Value, Error> {
    Ok(ctx.tools().call(tool, input).await?.into_result()?)
}

async fn record(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let now = ctx.now();
    let kind = str_of(&input, "kind").unwrap_or("consent").to_owned();
    let consent = kind == "consent";
    let contact_id = owned(&input, "contactId");
    let given = input.get("destination").and_then(Dest::of);
    let evidence_in = input.get("evidence");
    let mut problems: Vec<FieldProblem> = Vec::new();
    if consent && input.get("channel").is_none() {
        problems.push(FieldProblem::new("channel", "Name the Channel the consent is for."));
    }
    if consent && input.get("purpose").is_none() {
        problems.push(FieldProblem::new("purpose", "Name the Purpose the consent is for: marketing, or an informational category."));
    }
    if consent && input.get("wording").is_none() {
        problems.push(FieldProblem::new("wording", "Give the exact wording the person was shown or sent: consent is recorded with its wording."));
    }
    if input.get("source").is_none() {
        problems.push(FieldProblem::new("source", "Say how it was given (the source), such as web-form, signed-form, keyword, staff or checkout."));
    }
    if !problems.is_empty() {
        let paths: Vec<&str> = problems.iter().map(|p| p.path.as_str()).collect();
        let messages: Vec<&str> = problems.iter().map(|p| p.message.as_str()).collect();
        let message = format!("Missing evidence: {}. {}", paths.join(", "), messages.join(" "));
        return Err(ToolError::new(ErrorCode::InvalidInput, message).with_fields(problems).into());
    }
    let unblock = kind == "carrier-unblock";
    let recorder = ctx.tenant.principal.kind;
    if unblock && !CHANNEL_HANDLERS.contains(&recorder.as_str()) {
        return Err(forbidden("Only the person's own START reply lifts the carrier's block; it is recorded when the reply arrives.", None).into());
    }
    let source = str_of(&input, "source").unwrap_or_default().to_owned();
    if recorder == PrincipalKind::Visitor {
        if ctx.via.is_empty() {
            return Err(forbidden("A visitor records consent only through the page that shows the consent box.", None).into());
        }
        let own = consent
            && contact_id.is_none()
            && input.get("destination").is_some()
            && source == "web-form"
            && evidence_in.and_then(|e| e.get("pageUrl")).is_some()
            && input.get("at").is_none();
        if !own {
            return Err(forbidden("A consent box on a page records only its own consent: for the destination typed on it, as a web form, with the page as evidence.", None).into());
        }
    } else if contact_id.is_none() {
        return Err(invalid("contactId", "Name the Contact the consent is for.").into());
    }
    if recorder == PrincipalKind::LiveAiAgent {
        let request = consent && input.get("doubleOptIn") == Some(&Value::Bool(true)) && input.get("destination").is_none() && input.get("at").is_none() && evidence_in.is_none();
        if !request {
            return Err(forbidden(
                "Agents never record consent for a person. A Live AI agent may only send the business's confirmation request (doubleOptIn), and consent counts once the person answers it.",
                None,
            )
            .into());
        }
    }
    let at = at_of(str_of(&input, "at"), now)?;

    if let Some(id) = contact_id.as_ref().filter(|_| consent) {
        hold_records(db, &place.place(), std::slice::from_ref(id)).await?;
    }
    let contact = match &contact_id {
        None => None,
        Some(id) => contact_for(&ctx, db, &place, id, given.is_some()).await?,
    };
    let channel = owned(&input, "channel").or_else(|| unblock.then(|| "sms".to_owned()));
    let Some(destination) = given.clone().or_else(|| contact.as_ref().and_then(|c| primary_for(c, channel.as_deref()))) else {
        let what = if channel.as_deref() == Some("email") { "email address" } else { "phone number or email" };
        return Err(invalid("destination", format!("The Contact has no {what} for this.")).into());
    };
    if unblock && !destination.is_phone() {
        return Err(invalid("destination", "A carrier's block is lifted for a phone number.").into());
    }
    if let Some(given) = &given {
        match &contact {
            Some(contact) => check_destination(contact, given, channel.as_deref(), "destination")?,
            None => check_destination_kind(given, channel.as_deref(), "destination")?,
        }
    }
    let hash = hash_of(&deps.hash_key, &destination);
    let business = stored_business_of(db, &place.account_id, &place.sub_account_id).await?;
    let settings = load_scope(db, &place.scope(), false).await?;

    let opt_in_setting = channel.as_deref().and_then(double_opt_in_setting);
    let double_opt_in = consent
        && match input.get("doubleOptIn").and_then(Value::as_bool) {
            Some(given) => given,
            None => opt_in_setting.is_some_and(|s| value_of(&settings, s) == Value::Bool(true)),
        };
    let request = match value_of(&settings, "confirmationRequest") {
        Value::String(text) => text,
        other => other.to_string(),
    }
    .replace("{business}", &business.state.name);

    let claims_the_person = source == "staff" || (source == "keyword" && !is_own_act(&source, recorder.as_str(), double_opt_in));
    if let (true, true, Some(channel), Some(purpose)) = (consent, claims_the_person, channel.as_deref(), str_of(&input, "purpose")) {
        let found = person_match(&deps.hash_key, contact.as_ref(), Some(&destination), contact_id.clone().or_else(|| contact.as_ref().map(|c| c.id.clone())));
        let entries = entries_for(db, &place.account_id, &business.id, &found, Some(&at)).await?;
        let asked = Asked { channel, purpose, informational_span: value_of(&settings, "informationalOptOutsSpanChannels") == Value::Bool(true) };
        if standing_withdrawal(&entries, &asked).is_some() {
            return Err(invalid(
                "source",
                "The person withdrew this consent; only their own act lifts it: a form they fill in or sign, or a keyword reply as the Channel receives it or as they confirm it. Consent recorded by staff, or a keyword a User records, does not.",
            )
            .into());
        }
    }
    let from_evidence = |key: &str| evidence_in.and_then(|e| e.get(key)).cloned().unwrap_or(Value::Null);
    let evidence = json!({
        "pageUrl": from_evidence("pageUrl"),
        "ipAddress": from_evidence("ipAddress"),
        "userAgent": from_evidence("userAgent"),
        "reply": from_evidence("reply"),
        "recordingFileId": from_evidence("recordingFileId"),
        "confirmation": if double_opt_in { json!({ "requestedAt": iso_ms(now), "requestWording": request, "confirmedAt": null, "reply": null }) } else { Value::Null },
    });
    let principal = principal_of(&ctx);
    let entry = NewEntry {
        id: new_id(),
        account_id: place.account_id.clone(),
        sending_business_id: business.id.clone(),
        recorded_in: Some(place.sub_account_id.clone()),
        contact_id: contact_id.clone(),
        kind: kind.clone(),
        destination: destination.clone(),
        hash,
        channel: channel.clone(),
        purpose: owned(&input, "purpose"),
        written: consent && !double_opt_in && is_written(&source, false),
        awaiting_confirmation: double_opt_in,
        source: source.clone(),
        wording: owned(&input, "wording"),
        wording_version: owned(&input, "wordingVersion"),
        words: owned(&input, "words"),
        evidence,
        note: owned(&input, "note"),
        at,
        time_zone: time_zone_of(contact.as_ref(), str_of(&input, "timeZone")),
        recorded_by: (principal["kind"].as_str().unwrap_or_default().to_owned(), principal["id"].as_str().unwrap_or_default().to_owned()),
        copy_of: None,
    };
    append_entry(db, &entry).await?;
    log_entry(&ctx, &entry);
    ctx.activity.event(event(
        "consent.recorded",
        contact_id.as_deref(),
        json!({ "entryId": entry.id, "kind": entry.kind, "channel": channel, "purpose": entry.purpose, "sendingBusinessId": business.id }),
    ));

    if let Some(id) = contact_id.as_ref().filter(|_| unblock) {
        nested(&ctx, DND_BY_PERSON, json!({ "id": id, "channels": ["sms"], "on": false })).await?;
    }

    if let Some(channel) = channel.as_deref().filter(|_| double_opt_in) {
        if recorder == PrincipalKind::Visitor {
            let mut requested = BusinessEventInput::new(CONFIRMATION_REQUESTED, json_object(&json!({ "entryId": entry.id })));
            requested.record_kind = Some(ENTRY_KIND.to_owned());
            requested.record_id = Some(entry.id.clone());
            ctx.activity.event(requested);
        } else {
            let mut message = serde_json::Map::new();
            if let Some(id) = contact_id.as_ref().filter(|c| !c.is_empty()) {
                message.insert("contactId".to_owned(), Value::String(id.clone()));
            }
            message.insert("channel".to_owned(), Value::String(channel.to_owned()));
            match &destination {
                Dest::Phone(phone) => {
                    message.insert("to".to_owned(), Value::String(phone.clone()));
                }
                Dest::Email(email) => {
                    message.insert("to".to_owned(), Value::String(email.clone()));
                }
                Dest::Handle { .. } => {}
            }
            if channel == "email" {
                message.insert("subject".to_owned(), Value::String(confirmation_subject(&business.state.name)));
                message.insert("system".to_owned(), json!({}));
            }
            message.insert("body".to_owned(), Value::String(request.clone()));
            message.insert("purpose".to_owned(), Value::String("informational:consent-confirmation".to_owned()));
            nested(&ctx, "conversations.send", Value::Object(message)).await?;
        }
    }
    let kept = read_back(db, &place.account_id, &entry.id).await?;
    entry_as_seen(&ctx, db, &place, entry_out(&kept, None)).await
}

async fn withdraw(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let now = ctx.now();
    let Some(method) = owned(&input, "method") else {
        return Err(invalid(
            "method",
            "Say how the person asked (the method): keyword, spoken, email-reply, staff-request, unsubscribe-link, preferences, complaint or carrier. Any of them counts.",
        )
        .into());
    };
    let contact_id = owned(&input, "contactId");
    let given = input.get("destination").and_then(Dest::of);
    if contact_id.is_none() && given.is_none() {
        return Err(invalid("contactId", "Name the Contact or the destination the withdrawal is for.").into());
    }
    let input_kind = str_of(&input, "kind").unwrap_or("opt-out");
    let every_purpose = input.get("everyPurpose") == Some(&Value::Bool(true));
    if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        let caller = ctx.via.last();
        if !caller.is_some_and(|c| VISITOR_CALLERS.contains(&c.as_str())) {
            return Err(forbidden("A visitor withdraws consent only through an unsubscribe link or a preferences page.", None).into());
        }
        let own = contact_id.is_none()
            && given.as_ref().is_some_and(Dest::is_email)
            && input_kind == "opt-out"
            && str_of(&input, "channel") == Some("email")
            && VISITOR_METHODS.contains(&method.as_str());
        if !own {
            return Err(forbidden("An unsubscribe link or preferences page withdraws only its own email address’s consent to email.", None).into());
        }
    }
    let at = at_of(str_of(&input, "at"), now)?;
    let channel = if input_kind == "carrier-block" { Some(owned(&input, "channel").unwrap_or_else(|| "sms".to_owned())) } else { owned(&input, "channel") };
    let contact = match &contact_id {
        None => None,
        Some(id) => contact_for(&ctx, db, &place, id, given.is_some()).await?,
    };
    let Some(destination) = given.clone().or_else(|| contact.as_ref().and_then(|c| primary_for(c, channel.as_deref()))) else {
        return Err(invalid("destination", "The Contact has no phone number or email for this; name the destination.").into());
    };
    if let (Some(contact), Some(given)) = (&contact, &given) {
        check_destination(contact, given, channel.as_deref(), "destination")?;
    }
    let kind = if input_kind == "opt-out" { "withdrawal" } else { "carrier-block" };
    let span = informational_span(db, &place).await?;
    let purpose = if kind == "withdrawal" && !every_purpose {
        owned(&input, "purpose").or_else(|| (method != IMPORTED).then(|| "marketing".to_owned()))
    } else {
        None
    };
    let added = add_withdrawal(
        &deps,
        &ctx,
        db,
        &place,
        Withdrawal {
            kind,
            destination,
            contact_id: contact_id.clone(),
            channel: channel.clone(),
            purpose,
            method: method.clone(),
            words: owned(&input, "words"),
            note: owned(&input, "note"),
            at,
            time_zone: time_zone_of(contact.as_ref(), str_of(&input, "timeZone")),
        },
    )
    .await?;
    if let Some(id) = &contact_id {
        if kind == "carrier-block" || (OPTED_OUT.contains(&method.as_str()) && input.get("purpose").is_none() && !every_purpose) {
            let groups: Vec<&str> = match channel.as_deref() {
                None => DND_GROUPS.to_vec(),
                Some(channel) => vec![channel_of(channel).dnd],
            };
            nested(&ctx, DND_BY_PERSON, json!({ "id": id, "channels": groups, "on": true })).await?;
        }
    }
    let (entry, hash, business) = match added {
        Added::Standing(standing) => return Ok(json!({ "entry": entry_as_seen(&ctx, db, &place, entry_out(&standing, None)).await?, "states": [] })),
        Added::New { entry, hash, business } => (*entry, hash, business),
    };
    let mut kept = vec![journaled(&entry)];
    if let (None, Some(contact), true) = (&given, &contact, kind != "carrier-block") {
        for other in destinations_of(contact, channel.as_deref()) {
            let other_hash = hash_of(&deps.hash_key, &other);
            if other_hash == hash {
                continue;
            }
            let copy = NewEntry { id: new_id(), destination: other, hash: other_hash, copy_of: Some(entry.id.clone()), ..entry.clone() };
            append_entry(db, &copy).await?;
            kept.push(journaled(&copy));
        }
    }
    ctx.activity.event(event(
        "consent.withdrawn",
        entry.contact_id.as_deref(),
        json!({ "entryId": entry.id, "kind": kind, "channel": channel, "purpose": entry.purpose, "sendingBusinessId": business.id, "method": method, "entries": kept }),
    ));
    let entries = entries_for(db, &place.account_id, &business.id, &Match { hashes: vec![hash], contact_id: entry.contact_id.clone() }, None).await?;
    let states: Vec<Value> = states_of(&entries, &business.id, ctx.now() + 1000, span)
        .into_iter()
        .filter(|s| {
            let s_channel = s["channel"].as_str().unwrap_or_default();
            let s_purpose = s["purpose"].as_str().unwrap_or_default();
            s["status"] == "withdrawn"
                && kind == "withdrawal"
                && withdrawal_covers(channel.as_deref(), entry.purpose.as_deref(), &entry.source, &Asked { channel: s_channel, purpose: s_purpose, informational_span: span })
        })
        .collect();
    let read = read_back(db, &place.account_id, &entry.id).await?;
    let shown = entry_as_seen(&ctx, db, &place, entry_out(&read, None)).await?;
    let (_, states) = as_seen(&ctx, db, &place, Vec::new(), states).await?;
    Ok(json!({ "entry": shown, "states": states }))
}

async fn dispatch_block(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let phone = input.get("destination").and_then(|d| d.get("phone")).and_then(Value::as_str).unwrap_or_default().to_owned();
    let destination = Dest::Phone(phone);
    check_destination_kind(&destination, Some("sms"), "destination")?;
    let added = add_withdrawal(
        &deps,
        &ctx,
        db,
        &place,
        Withdrawal {
            kind: "carrier-block",
            destination,
            contact_id: owned(&input, "contactId"),
            channel: Some("sms".to_owned()),
            purpose: None,
            method: "carrier".to_owned(),
            words: None,
            note: Some(owned(&input, "note").unwrap_or_else(|| "The carrier refused a text with error 21610: the person replied STOP and must text START to get texts again.".to_owned())),
            at: iso_ms(ctx.now()),
            time_zone: "UTC".to_owned(),
        },
    )
    .await?;
    let (entry, business) = match added {
        Added::Standing(standing) => return Ok(json!({ "entry": entry_as_seen(&ctx, db, &place, entry_out(&standing, None)).await? })),
        Added::New { entry, business, .. } => (*entry, business),
    };
    ctx.activity.event(event(
        "consent.withdrawn",
        entry.contact_id.as_deref(),
        json!({ "entryId": entry.id, "kind": entry.kind, "channel": entry.channel, "purpose": null, "sendingBusinessId": business.id, "method": "carrier", "entries": [journaled(&entry)] }),
    ));
    let read = read_back(db, &place.account_id, &entry.id).await?;
    Ok(json!({ "entry": entry_as_seen(&ctx, db, &place, entry_out(&read, None)).await? }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let contact_id = owned(&input, "contactId");
    let given = input.get("destination").and_then(Dest::of);
    if contact_id.is_none() && given.is_none() {
        return Err(invalid("contactId", "Name the Contact or the destination whose ledger to read.").into());
    }
    let business = business_of(db, &place.account_id, &place.sub_account_id).await?;
    let found = match &contact_id {
        Some(id) => {
            require_contact(&ctx, db, &place, id).await?;
            let person = match contact_of(&ctx, id, "contacts.get").await {
                Ok(person) => Some(person),
                Err(Error::Tool(error)) if error.code == ErrorCode::NotFound => None,
                Err(error) => return Err(error),
            };
            let hashes = person_match(&deps.hash_key, person.as_ref(), None, None).hashes;
            let hash = given.as_ref().map(|d| hash_of(&deps.hash_key, d));
            contact_entries(db, &place.account_id, id, hash.as_deref(), Some((&business.id, &hashes))).await?
        }
        None => {
            let hash = given.as_ref().map(|d| hash_of(&deps.hash_key, d)).unwrap_or_default();
            entries_for(db, &place.account_id, &business.id, &Match { hashes: vec![hash], contact_id: None }, None).await?
        }
    };
    let mut erased: IndexSet<String> = IndexSet::new();
    let candidates: IndexSet<String> =
        found.iter().filter(|e| !e.erased && e.recorded_in.as_deref() == Some(place.sub_account_id.as_str())).filter_map(|e| e.contact_id.clone()).collect();
    for id in candidates {
        if was_erased(&ctx, &id).await? {
            erased.insert(id);
        }
    }
    let shown: Vec<EntryRow> = found
        .into_iter()
        .map(|e| if e.contact_id.as_ref().is_some_and(|c| erased.contains(c)) { EntryRow { erased: true, ..e } } else { e })
        .collect();
    let span = informational_span(db, &place).await?;
    let mine: Vec<EntryRow> = shown.iter().filter(|e| e.sending_business_id == business.id).cloned().collect();
    let states = states_of(&mine, &business.id, ctx.now(), span);
    let outs: Vec<Value> = shown.iter().map(|e| entry_out(e, None)).collect();
    let all = match (&contact_id, &given) {
        (Some(id), None) => with_dnd(outs, dnd_changes(&ctx, &business.id, id).await?),
        _ => outs,
    };
    let page = page_of(all.len(), &input);
    let (entries, states) = as_seen(&ctx, db, &place, all, states).await?;
    Ok(json!({ "entries": entries[page.start..page.end], "cursor": page.cursor, "states": states }))
}

async fn export_evidence(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let contact = contact_of(&ctx, str_of(&input, "contactId").unwrap_or_default(), "contacts.get").await?;
    let business = business_of(db, &place.account_id, &place.sub_account_id).await?;
    let hashes = person_match(&deps.hash_key, Some(&contact), None, None).hashes;
    let found = contact_entries(db, &place.account_id, &contact.id, None, Some((&business.id, &hashes))).await?;
    let (entries, _) = as_seen(&ctx, db, &place, found.iter().map(|e| entry_out(e, None)).collect(), Vec::new()).await?;
    let file = json!({ "contactId": contact.id, "sendingBusiness": { "id": business.id, "name": business.state.name }, "entries": entries });
    let content = madops_base::json::stringify_pretty(&file);
    let principal = principal_of(&ctx);
    let name = format!("consent-evidence-{}.json", &iso_ms(ctx.now())[..10]);
    let store = deps.files()?;
    let saved = add_record_file(
        db,
        &place.place(),
        store.as_ref(),
        RecordFile {
            record_id: &contact.id,
            name: &name,
            content_type: "application/json",
            content: content.as_bytes(),
            created_by: CreatedBy { kind: principal["kind"].as_str().unwrap_or_default().to_owned(), id: principal["id"].as_str().unwrap_or_default().to_owned() },
        },
    )
    .await?;
    ctx.activity.change(ChangeLine::new(
        "consent-evidence-export",
        &saved.id,
        None,
        Some(json_object(&json!({ "contactId": contact.id, "entries": found.len() }))),
        None,
        saved.version,
    ));
    Ok(json!({ "fileId": saved.id, "entries": found.len() }))
}

async fn confirm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let contact_id = owned(&input, "contactId");
    let given = input.get("destination").and_then(Dest::of);
    let channel = str_of(&input, "channel").unwrap_or_default().to_owned();
    let reply = str_of(&input, "reply").unwrap_or_default().to_owned();
    if contact_id.is_none() && given.is_none() {
        return Err(invalid("contactId", "Name the Contact or the destination that answered.").into());
    }
    let at = at_of(str_of(&input, "at"), ctx.now())?;
    let contact = match &contact_id {
        None => None,
        Some(id) => contact_for(&ctx, db, &place, id, given.is_some()).await?,
    };
    let Some(destination) = given.clone().or_else(|| contact.as_ref().and_then(|c| primary_for(c, Some(&channel)))) else {
        return Err(invalid("destination", "The Contact has no destination on that Channel; name it.").into());
    };
    if let (Some(contact), Some(given)) = (&contact, &given) {
        check_destination(contact, given, Some(&channel), "destination")?;
    }
    let hash = hash_of(&deps.hash_key, &destination);
    let business = business_of(db, &place.account_id, &place.sub_account_id).await?;
    let entries = if business.stored {
        entries_for(db, &place.account_id, &business.id, &Match { hashes: vec![hash.clone()], contact_id: None }, Some(&at)).await?
    } else {
        Vec::new()
    };
    let waiting = entries
        .iter()
        .filter(|e| e.kind == "consent" && e.awaiting_confirmation && e.destination_hash == hash && e.channel.as_deref().is_some_and(|c| same_channel(c, &channel)))
        .next_back();
    let Some(waiting) = waiting else { return Err(invalid("reply", "No consent waits for an answer on that destination and Channel.").into()) };
    confirm_entry(&ctx, db, &place.account_id, waiting, &channel, &reply, &at).await?;
    let read = read_back(db, &place.account_id, &waiting.id).await?;
    entry_as_seen(&ctx, db, &place, entry_out(&read, None)).await
}

async fn replies(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = sub_of(&ctx.tenant)?;
    let contact_id = owned(&input, "contactId");
    let given = input.get("destination").and_then(Dest::of);
    let channel = str_of(&input, "channel").unwrap_or_default().to_owned();
    let reply = str_of(&input, "reply").unwrap_or_default();
    if contact_id.is_none() && given.is_none() {
        return Err(invalid("contactId", "Name the Contact or the destination the reply came from.").into());
    }
    let contact = match &contact_id {
        None => None,
        Some(id) => contact_for(&ctx, db, &place, id, given.is_some()).await?,
    };
    let destination = given.clone().or_else(|| contact.as_ref().and_then(|c| primary_for(c, Some(&channel))));
    if let (Some(contact), Some(given)) = (&contact, &given) {
        check_destination(contact, given, Some(&channel), "destination")?;
    }
    let email = same_channel(&channel, "email");
    let said = if email { own_words(reply) } else { reply.to_owned() };
    let read = if email { email_meaning(&said) } else { reply_meaning(&said) };
    let meaning = match str_of(&input, "carrier") {
        Some("opt-out") => {
            if matches!(read, ReplyMeaning::OptOut { .. }) {
                read
            } else {
                ReplyMeaning::OptOut { everything: false }
            }
        }
        Some("opt-in") => ReplyMeaning::OptIn,
        _ => read,
    };
    let business = business_of(db, &place.account_id, &place.sub_account_id).await?;
    let entries = if business.stored {
        let found = person_match(&deps.hash_key, contact.as_ref(), destination.as_ref(), contact_id.clone());
        entries_for(db, &place.account_id, &business.id, &found, None).await?
    } else {
        Vec::new()
    };
    let mut withdraws: Vec<String> = Vec::new();
    let mut every = false;
    if let ReplyMeaning::OptOut { everything } = meaning {
        every = everything;
        withdraws.push("marketing".to_owned());
        if everything {
            for e in &entries {
                if let Some(purpose) = e.purpose.as_ref().filter(|p| p.starts_with("informational:")) {
                    if !withdraws.contains(purpose) {
                        withdraws.push(purpose.clone());
                    }
                }
            }
        }
    }
    let phone = destination.as_ref().is_some_and(Dest::is_phone);
    let texts = same_channel(&channel, "sms");
    let blocked = phone && texts && destination.as_ref().is_some_and(|d| carrier_block(&entries, &hash_of(&deps.hash_key, d)).is_some());
    let opting_out = matches!(meaning, ReplyMeaning::OptOut { .. });
    let starts = meaning == ReplyMeaning::None && starts_with_opt_out(&said);
    let word = match meaning {
        ReplyMeaning::OptOut { .. } => "opt-out",
        ReplyMeaning::OptIn => "opt-in",
        ReplyMeaning::None => "none",
    };
    Ok(json!({
        "meaning": word,
        "withdraws": withdraws,
        "everyPurpose": opting_out && every,
        "carrierBlocked": blocked,
        "blocksTexts": opting_out && phone && texts,
        "startsWithOptOut": starts,
    }))
}

const DND_CHANNEL: [(&str, &str); 4] = [("sms", "sms"), ("email", "email"), ("calls", "call"), ("whatsapp", "whatsapp")];

fn dnd_of(state: &Value) -> Vec<String> {
    state.get("dnd").and_then(Value::as_array).map_or_else(Vec::new, |groups| groups.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

async fn dnd_changes(ctx: &Ctx, sending_business_id: &str, contact_id: &str) -> Result<Vec<Value>, Error> {
    let mut logged: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut ask = json!({ "recordId": contact_id, "limit": 200 });
        if let Some(cursor) = &cursor {
            ask["cursor"] = Value::String(cursor.clone());
        }
        let CallResult::Ok { data, .. } = ctx.tools().call("activity-log.list", ask).await? else { return Ok(Vec::new()) };
        logged.extend(data.get("entries").and_then(Value::as_array).cloned().unwrap_or_default());
        cursor = data.get("cursor").and_then(Value::as_str).map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    let mut out = Vec::new();
    for entry in logged.iter().rev() {
        let action = entry.get("action").and_then(Value::as_str).unwrap_or_default();
        if action != "contacts.dnd.set" && action != "activity-log.undo" {
            continue;
        }
        let line = entry.get("lines").and_then(Value::as_array).and_then(|lines| {
            lines.iter().find(|l| l.get("recordKind").and_then(Value::as_str) == Some("contact") && l.get("recordId").and_then(Value::as_str) == Some(contact_id))
        });
        let Some(line) = line else { continue };
        let was = dnd_of(line.get("before").unwrap_or(&Value::Null));
        let now = dnd_of(line.get("after").unwrap_or(&Value::Null));
        let on: Vec<String> = now.iter().filter(|g| !was.contains(g)).cloned().collect();
        let off: Vec<String> = was.iter().filter(|g| !now.contains(g)).cloned().collect();
        if on.is_empty() && off.is_empty() {
            continue;
        }
        let groups = if on.is_empty() { &off } else { &on };
        let mut notes = Vec::new();
        if !on.is_empty() {
            notes.push(format!("Do Not Disturb turned on for {}.", on.join(", ")));
        }
        if !off.is_empty() {
            notes.push(format!("Do Not Disturb turned off for {}; that lifts no opt-out.", off.join(", ")));
        }
        let channel = if groups.len() == 1 { DND_CHANNEL.iter().find(|(g, _)| *g == groups[0]).map(|(_, c)| *c) } else { None };
        let at = entry.get("at").cloned().unwrap_or(Value::Null);
        let principal = entry.get("principal").cloned().unwrap_or(Value::Null);
        out.push(json!({
            "id": entry.get("id").cloned().unwrap_or(Value::Null),
            "kind": "dnd",
            "dnd": if on.is_empty() { "off" } else { "on" },
            "sendingBusinessId": sending_business_id,
            "contactId": contact_id,
            "destination": null,
            "destinationHash": format!("dnd:{contact_id}"),
            "channel": channel,
            "purpose": null,
            "written": false,
            "awaitingConfirmation": false,
            "source": "dnd",
            "wording": null,
            "wordingVersion": null,
            "words": null,
            "evidence": Value::Object(no_evidence()),
            "note": notes.join(" "),
            "at": { "at": at, "timeZone": "UTC" },
            "recordedAt": at,
            "recordedBy": { "kind": principal.get("kind").cloned().unwrap_or(Value::Null), "id": principal.get("id").cloned().unwrap_or(Value::Null) },
            "erased": false,
        }));
    }
    Ok(out)
}

fn at_text(entry: &Value) -> String {
    entry.get("at").and_then(|a| a.get("at")).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn with_dnd(entries: Vec<Value>, dnd: Vec<Value>) -> Vec<Value> {
    let mut out = entries;
    for d in dnd {
        let when = at_text(&d);
        let at = out.iter().position(|e| js::cmp16(&at_text(e), &when) == std::cmp::Ordering::Greater).unwrap_or(out.len());
        out.insert(at, d);
    }
    out
}

pub fn tools() -> Vec<Tool> {
    let edit = Permission { module: "contacts", action: RoleAction::Edit };
    let view = Permission { module: "contacts", action: RoleAction::View };
    vec![
        Tool {
            name: "consent.record",
            calls: Some(Calls::Only(vec!["conversations.send"])),
            title: "Record consent",
            description: "Records a Contact’s consent (or, from a hosted page’s consent box, a destination’s) for a Channel and Purpose with the exact wording shown, how it was given and its evidence; under double opt-in it sends the Sending business’s configured confirmation request (consent-settings), never the caller’s text; and, from a Channel’s own reply handler only, the person’s START that lifts a carrier’s block. Entries are added, never edited; answer a mistake with consent.withdraw. Agents never record consent for a person. Consent \"given to staff\" never lifts the person’s own opt-out.",
            input: z::object([
                ("contactId", id().optional()),
                ("kind", z::enumeration(&["consent", "carrier-unblock"]).default("consent")),
                ("destination", destination().optional()),
                ("channel", channel_kind().optional()),
                ("purpose", purpose().optional()),
                ("source", z::string().trim().min(1).optional()),
                ("wording", z::string().trim().min(1).optional()),
                ("wordingVersion", z::string().optional()),
                ("words", z::string().optional()),
                ("evidence", evidence_input().optional()),
                ("note", z::string().optional()),
                ("at", instant().optional()),
                ("timeZone", time_zone().optional()),
                ("doubleOptIn", z::boolean().optional()),
            ]),
            output: ledger_entry(),
            scope: ToolScope::SubAccount,
            tables: vec!["consent_entries", "sending_businesses"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("The ledger is append-only: record a withdrawal with consent.withdraw instead."),
            permission: edit,
            includes: vec![DND_BY_PERSON],
            principals: recorders(),
            copy: record_data(),
            examples: vec![
                json!({ "contactId": EXAMPLE_ID, "channel": "sms", "purpose": "marketing", "source": "web-form", "wording": "Yes, text me offers." }),
                json!({ "contactId": EXAMPLE_ID, "channel": "email", "purpose": "informational:receipts", "source": "checkout", "wording": "Email me my receipts." }),
            ],
            handler: handler(record),
            ..Tool::default()
        },
        Tool {
            name: "consent.withdraw",
            title: "Record a withdrawal or opt-out",
            description: "Records that a person withdrew consent, however they asked: an opt-out word, a spoken request, an email reply, a request to staff, an unsubscribe link, a complaint, or the carrier’s block after STOP. It covers the Channel it names, or every Channel when it names none, takes effect before the next send and cannot be undone.",
            input: z::object([
                ("contactId", id().optional()),
                ("destination", destination().optional()),
                ("kind", z::enumeration(&["opt-out", "carrier-block"]).default("opt-out")),
                ("channel", channel_kind().optional()),
                ("purpose", purpose().optional()),
                ("everyPurpose", z::literal(true).optional()),
                ("method", z::string().trim().min(1).optional()),
                ("words", z::string().optional()),
                ("note", z::string().optional()),
                ("at", instant().optional()),
                ("timeZone", time_zone().optional()),
            ]),
            output: z::object([("entry", ledger_entry()), ("states", z::array(consent_state()))]),
            includes: vec![DND_BY_PERSON],
            scope: ToolScope::SubAccount,
            tables: vec!["consent_entries", "sending_businesses"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Only the person’s own act lifts a withdrawal: a form they fill in or sign, a keyword reply, or START for a carrier’s block."),
            permission: edit,
            principals: withdrawers(),
            history: true,
            copy: record_data(),
            examples: vec![
                json!({ "contactId": EXAMPLE_ID, "channel": "sms", "method": "keyword", "words": "STOP" }),
                json!({ "destination": { "phone": "+14155550100" }, "channel": "call", "method": "staff-request" }),
            ],
            handler: handler(withdraw),
            ..Tool::default()
        },
        Tool {
            name: "consent.dispatch.block",
            title: "Record the carrier's block a text met as it left",
            description: "For the dispatcher only: the carrier confirmed it refused a text because the number replied STOP to this sender. The block is kept in the ledger as consent.withdraw keeps one (kind carrier-block), so every later text to the number is stopped until the person texts START. A block that stands is kept once.",
            input: z::object([
                ("destination", json_param(z::object([("phone", z::string().trim().min(1))]))),
                ("contactId", id().optional()),
                ("note", z::string().optional()),
            ]),
            output: z::object([("entry", ledger_entry())]),
            scope: ToolScope::SubAccount,
            tables: vec!["consent_entries", "sending_businesses"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Only the person’s own act lifts a withdrawal: START for a carrier’s block."),
            permission: edit,
            principals: vec![PrincipalKind::System],
            copy: record_data(),
            examples: vec![json!({ "destination": { "phone": "+14155550100" } })],
            handler: handler(dispatch_block),
            ..Tool::default()
        },
        Tool {
            name: "consent.confirm",
            title: "Confirm a double opt-in",
            description: "Records the person's answer to a double opt-in request: the waiting consent for that destination, Channel and Sending business counts from then, with the reply and its time as evidence. Called by a Channel's inbound reply handler only; Users and agents cannot confirm for the person.",
            input: z::object([
                ("contactId", id().optional()),
                ("destination", destination().optional()),
                ("channel", channel_kind()),
                ("reply", z::string().trim().min(1)),
                ("at", instant().optional()),
            ]),
            output: ledger_entry(),
            scope: ToolScope::SubAccount,
            tables: vec!["consent_confirmations"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("The ledger is append-only: record a withdrawal with consent.withdraw instead."),
            permission: edit,
            principals: channel_handlers(),
            copy: record_data(),
            examples: vec![json!({ "destination": { "phone": "+14155550100" }, "channel": "sms", "reply": "YES" })],
            handler: handler(confirm),
            ..Tool::default()
        },
        Tool {
            name: "consent.list",
            title: "Read the consent ledger",
            description: "A Contact’s or a destination’s consent history, oldest first: every consent, withdrawal and carrier block, with the current state per destination, Channel and Purpose. A destination’s history stays after its Contact is erased, down to the legal minimum.",
            input: page_input().extend([("contactId", id().optional()), ("destination", json_param(destination()).optional())]),
            output: z::object([("entries", z::array(ledger_entry())), ("cursor", z::string().nullable()), ("states", z::array(consent_state()))]),
            scope: ToolScope::SubAccount,
            action_class: ActionClass::Read,
            undo: UndoRule::none("Reads change nothing."),
            permission: view,
            principals: readers(),
            copy: record_data(),
            includes: vec!["activity-log.list"],
            examples: vec![json!({ "contactId": EXAMPLE_ID }), json!({ "destination": { "phone": "+14155550100" } })],
            handler: handler(list),
            ..Tool::default()
        },
        Tool {
            name: "consent.evidence.export",
            title: "Export consent evidence",
            description: "Writes a JSON file among the Contact’s files with every consent and withdrawal on file for it, each with its wording, source, time and evidence, and the Sending business it is kept for. Read it through records.files.link. It is a disclosure and cannot be undone.",
            input: z::object([("contactId", id())]),
            output: z::object([("fileId", id()), ("entries", z::number().int().nonnegative())]),
            scope: ToolScope::SubAccount,
            tables: vec!["record_files"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An export is a disclosure; delete the file to remove it."),
            permission: Permission { module: "contacts", action: RoleAction::Export },
            principals: PRINCIPALS.to_vec(),
            copy: record_data(),
            examples: vec![json!({ "contactId": EXAMPLE_ID })],
            handler: handler(export_evidence),
            ..Tool::default()
        },
        Tool {
            name: "consent.replies.read",
            title: "Read what a reply means for consent",
            description: "What a person's reply means for consent, as Consent reads every reply: an opt-out (stop, stopall, quit, end, revoke, opt out, cancel or unsubscribe, in any casing, with punctuation, emoji, spaces or wide letters, or the usual opt-out word of a language of the countries we text abroad, such as STOPP, ARRÊT or BAJA, each alone or with only filler words around it, such as 'stop please', 'please stop', 'stop texting me', 'unsubscribe me' or 'no more texts', an email's above the original it quotes, or as its first line whatever sign-off follows; a reply that says more, such as 'Cancel my 3pm' or 'stop by at 3', opts out of nothing and says so for staff) and the Purposes it withdraws, one consent.withdraw each (STOPALL also one with everyPurpose, for every Purpose none is on file for); for an opt-out texted from a phone number, that it also stops every text to the number until START, as the carrier does (one consent.withdraw with kind carrier-block); or a START, YES or UNSTOP; and whether the carrier's block after STOP stands on the number, so START is recorded with consent.record only then. A Channel's reply handler calls it for every inbound message. Nothing is written.",
            input: z::object([
                ("contactId", id().optional()),
                ("destination", json_param(destination()).optional()),
                ("channel", channel_kind()),
                ("reply", z::string().min(1).max(2000)),
                ("carrier", z::enumeration(&["opt-out", "opt-in"]).optional()),
            ]),
            output: z::object([
                ("meaning", z::enumeration(&["opt-out", "opt-in", "none"])),
                ("withdraws", z::array(purpose())),
                ("everyPurpose", z::boolean()),
                ("carrierBlocked", z::boolean()),
                ("blocksTexts", z::boolean()),
                ("startsWithOptOut", z::boolean()),
            ]),
            scope: ToolScope::SubAccount,
            action_class: ActionClass::Read,
            undo: UndoRule::none("Reads change nothing."),
            permission: view,
            principals: readers().into_iter().chain([PrincipalKind::Provider]).collect(),
            copy: record_data(),
            examples: vec![
                json!({ "destination": { "phone": "+14155550100" }, "channel": "sms", "reply": "Stop." }),
                json!({ "contactId": EXAMPLE_ID, "channel": "sms", "reply": "START" }),
            ],
            handler: handler(replies),
            ..Tool::default()
        },
    ]
}

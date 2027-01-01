// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::{iso_ms, same_value};
use madops_base::record::{EXAMPLE_ID, ID, Place, RecordInfo, bump_versions, db_of, find_records, lock_owner_change, merged_into, not_found, one, place_of, record_tool, row_iso, rows, state_of, text};
use madops_base::runtime::Platform;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::contact::visible_contact;
use crate::schemas::DND_CHANNELS;
use crate::store::{ContactState, KIND, Typed, log_contact, typed_of, write_typed};

fn kept_schema() -> z::Schema {
    z::object([("module", z::string()), ("what", z::string()), ("why", z::string()), ("ids", z::array(ID.clone())), ("count", z::number().int())])
}

fn kept_of(value: &Value) -> Vec<Value> {
    let Some(items) = value.as_array() else { return Vec::new() };
    let schema = kept_schema();
    items.iter().filter_map(|entry| schema.parse(entry).ok()).collect()
}

fn event(ctx: &Ctx, kind: &str, id: &str, data: Value) {
    let mut event = BusinessEventInput::new(kind, data.as_object().cloned().unwrap_or_default());
    event.record_kind = Some(KIND.to_owned());
    event.record_id = Some(id.to_owned());
    ctx.activity.event(event);
}

async fn erase(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or("").to_owned();
    let mut merged = merged_into(db, &place, &id).await?;
    loop {
        lock_owner_change(db, &place, &[merged.as_slice(), std::slice::from_ref(&id)].concat()).await?;
        let now = merged_into(db, &place, &id).await?;
        if now.iter().all(|one| merged.contains(one)) {
            merged = now;
            break;
        }
        merged = now;
    }
    let record = visible_contact(&ctx, &place, &id, true, true).await?.record;
    for one in merged {
        if let Some(gone) = find_records(db, &place, std::slice::from_ref(&one), false).await?.get(&one) {
            erase_one(&ctx, db, &place, gone).await?;
        }
    }
    let erased_at = erase_one(&ctx, db, &place, &record).await?;
    Ok(json!({ "id": record.id, "erasedAt": erased_at }))
}

async fn erase_one(ctx: &Ctx, db: &Db, place: &Place, record: &RecordInfo) -> Result<String, Error> {
    let erased = rows(db, "SELECT erased, record_version FROM public.contact_erase($1, $2, $3)", &[text(&place.sub_account_id), text(&place.account_id), text(&record.id)]).await?;
    let row = erased.first();
    let erased_at = row.and_then(|r| row_iso(r, "erased")).unwrap_or_else(|| iso_ms(ctx.now()));
    let version = row.and_then(|r| r.i64("record_version")).unwrap_or(record.version + 1);
    ctx.activity.change(ChangeLine::new("contact-erasure", &record.id, None, json!({ "erasedAt": erased_at }).as_object().cloned(), Some(record.version), version));
    event(ctx, "contacts.erased", &record.id, json!({ "contactId": record.id, "erasedAt": erased_at }));
    Ok(erased_at)
}

async fn erasure(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or("");
    let row = one(
        db,
        "SELECT erased_at, completed_at, kept FROM contact_erasures WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    Ok(json!({ "id": id, "erasedAt": row_iso(&row, "erased_at"), "completedAt": row_iso(&row, "completed_at"), "kept": kept_of(&row.value("kept")) }))
}

pub(crate) fn next_dnd<T: AsRef<str>>(before: &[String], channels: &[T], on: bool) -> Vec<String> {
    let mut next: Vec<String> = if on {
        let mut all: Vec<String> = Vec::new();
        for c in before.iter().map(String::as_str).chain(channels.iter().map(AsRef::as_ref)) {
            if !all.iter().any(|held| held == c) {
                all.push(c.to_owned());
            }
        }
        all
    } else {
        before.iter().filter(|c| !channels.iter().any(|off| off.as_ref() == c.as_str())).cloned().collect()
    };
    next.sort_by(|a, b| madops_base::shared::js::cmp16(a, b));
    next
}

pub(crate) fn reached_by<'a>(typed: &'a Typed, group: &str) -> Vec<&'a str> {
    let (first, more) = match group {
        "email" => (&typed.email, &typed.emails),
        "sms" | "calls" | "whatsapp" => (&typed.phone, &typed.phones),
        _ => return Vec::new(),
    };
    first.iter().chain(more.iter().map(|v| &v.value)).map(String::as_str).collect()
}

async fn change_dnd(ctx: &Ctx, id: &str, channels: &[String], on: bool, address: Option<&str>) -> Result<(String, Vec<String>, Option<String>, bool), Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = visible_contact(ctx, &place, id, true, false).await?;
    let record = found.record;
    let before = typed_of(&found.row);
    let mut next = before.clone();
    let left = |group: &str| address.is_some_and(|a| reached_by(&before, group).iter().any(|held| *held != a));
    let channels: Vec<String> = channels.iter().filter(|c| !left(c)).cloned().collect();
    next.dnd = next_dnd(&before.dnd, &channels, on);
    if same_value(&json!(next.dnd), &json!(before.dnd)) {
        return Ok((record.id, before.dnd, before.first_name, false));
    }
    write_typed(db, &place, &record.id, &next).await?;
    let version = bump_versions(db, &place, std::slice::from_ref(&record.id)).await?.get(&record.id).copied().unwrap_or(record.version + 1);
    let shared = state_of(&record.shared());
    log_contact(
        ctx,
        &record.id,
        Some(&ContactState { typed: before.clone(), shared: shared.clone(), version: record.version, attached: None, score: None }),
        &ContactState { typed: next.clone(), shared, version, attached: None, score: None },
    );
    let changed: Vec<String> = if on { next.dnd.iter().filter(|c| !before.dnd.contains(c)).cloned().collect() } else { before.dnd.iter().filter(|c| !next.dnd.contains(c)).cloned().collect() };
    event(ctx, "contacts.dnd.changed", &record.id, json!({ "contactId": record.id, "channels": changed, "on": on }));
    Ok((record.id, next.dnd, before.first_name, true))
}

pub(crate) fn checked_channel(group: &str) -> Option<&'static str> {
    match group {
        "sms" => Some("sms"),
        "email" => Some("email"),
        "calls" => Some("call"),
        "whatsapp" => Some("whatsapp"),
        _ => None,
    }
}

async fn opt_outs_on(ctx: &Ctx, contact_id: &str, name: &str, groups: &[String]) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for group in groups {
        let Some(channel) = checked_channel(group) else { continue };
        let checked = ctx.tools().call("consent.check", json!({ "contactId": contact_id, "channel": channel, "purpose": "marketing" })).await?;
        let Some(decision) = checked.answered_or(&[ErrorCode::InvalidInput, ErrorCode::NotFound])? else { continue };
        if decision.get("refusal").and_then(Value::as_str) != Some("withdrawn") {
            continue;
        }
        let name = if name.is_empty() { "The Contact" } else { name };
        let (message, fix) = (decision["message"].as_str().unwrap_or_default(), decision["fix"].as_str().unwrap_or_default());
        out.push(json!({ "channel": group, "reason": format!("{} {fix}", message.replacen("The person", name, 1)) }));
    }
    Ok(out)
}

fn channels_of(input: &Value) -> Vec<String> {
    match &input["channels"] {
        Value::String(all) if all == "all" => DND_CHANNELS.iter().map(|c| (*c).to_owned()).collect(),
        other => other.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
    }
}

async fn dnd_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let on = input["on"].as_bool().unwrap_or(false);
    let channels = channels_of(&input);
    let (id, dnd, first_name, changed) = change_dnd(&ctx, input["id"].as_str().unwrap_or(""), &channels, on, None).await?;
    let opt_outs = if on { Vec::new() } else { opt_outs_on(&ctx, &id, first_name.as_deref().unwrap_or(""), &channels).await? };
    let out = json!({ "id": id, "dnd": dnd, "optOuts": opt_outs });
    Ok(if changed { out } else { kept(&ctx, out) })
}

pub(crate) async fn set_by_staff(ctx: &Ctx, id: &str, channel: &str) -> Result<bool, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = one(
        db_of(ctx)?,
        "SELECT a.action NOT LIKE 'contacts.merge%' AND NOT EXISTS (SELECT 1 FROM activity_log_lines c WHERE c.account_id = l.account_id AND c.entry_id = l.entry_id AND c.record_kind = 'consent-entry') AS staff
           FROM activity_log_lines l JOIN activity_log a ON a.account_id = l.account_id AND a.id = l.entry_id
          WHERE l.account_id = $2 AND l.sub_account_id = $1 AND l.record_kind = 'contact' AND l.record_id = $3
            AND l.after -> 'dnd' ? $4 AND (l.before -> 'dnd' ? $4) IS NOT TRUE
          ORDER BY a.at DESC, a.id DESC LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), text(channel)],
    )
    .await?;
    Ok(found.and_then(|r| r.bool("staff")) == Some(true))
}

async fn dnd_by_person(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let on = input["on"].as_bool().unwrap_or(false);
    let mut channels = channels_of(&input);
    let id = input["id"].as_str().unwrap_or("");
    if !on {
        let mut theirs = Vec::new();
        for channel in channels {
            if !set_by_staff(&ctx, id, &channel).await? {
                theirs.push(channel);
            }
        }
        channels = theirs;
    }
    let (id, dnd, _, changed) = change_dnd(&ctx, id, &channels, on, input["address"].as_str()).await?;
    let out = json!({ "id": id, "dnd": dnd });
    Ok(if changed { out } else { kept(&ctx, out) })
}

pub fn privacy_tools() -> Vec<Tool> {
    let erase = record_tool(Tool {
        name: "contacts.erase",
        title: "Erase a Contact for good",
        description: "On an erasure request: erases a Contact, live or in the trash, with every Contact merged into it that is still in the trash. Its fields, notes, files and links go, its values are blanked in the Activity log, and the erasure is recorded so a restore from backup replays it. Required financial records, signed documents (no longer linked to the Contact; contacts.erasures.get lists them as kept) and a minimal opt-out fingerprint stay. It cannot be undone.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("erasedAt", z::bounded_instant())]),
        tables: vec![
            "contacts",
            "contact_values",
            "contact_scores",
            "contact_score_events",
            "contact_erasures",
            "records",
            "record_state",
            "record_tags",
            "record_followers",
            "record_links",
            "record_files",
            "record_notes",
            "owned_files",
            "record_file_blobs",
        ],
        action_class: ActionClass::Irreversible,
        permission: Permission { module: "contacts", action: RoleAction::Delete },
        sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(erase),
        ..Tool::default()
    });

    let erasure = record_tool(Tool {
        name: "contacts.erasures.get",
        title: "Read an erasure",
        description: "That a Contact was erased, when every copy was erased too (completedAt; null while the Activity log's values are still being blanked), and what the erasure kept and why (kept: the module, what, why and the ids of what it kept, such as signed documents kept as the business's legal record).",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("erasedAt", z::bounded_instant()), ("completedAt", z::bounded_instant().nullable()), ("kept", z::array(kept_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(erasure),
        ..Tool::default()
    });

    let dnd = record_tool(Tool {
        name: "contacts.dnd.set",
        title: "Turn Do Not Disturb on or off",
        description: "Turns Do Not Disturb on or off for all Channels or chosen ones. While it is on, nothing goes out to the Contact on those Channels; inbound messages still arrive. Turning it off never lifts an opt-out the Contact gave (consent.opt-outs.undo does).",
        input: z::object([("id", ID.clone()), ("channels", z::union(vec![z::literal("all"), z::array(z::enumeration(&DND_CHANNELS)).min(1)])), ("on", z::boolean())]),
        output: z::object([("id", ID.clone()), ("dnd", z::array(z::string())), ("optOuts", z::array(z::object([("channel", z::string()), ("reason", z::string())])))]),
        tables: vec!["contacts", "records"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        includes: vec!["consent.check"],
        examples: vec![json!({ "id": EXAMPLE_ID, "channels": ["sms"], "on": true }), json!({ "id": EXAMPLE_ID, "channels": "all", "on": false })],
        handler: handler(dnd_set),
        ..Tool::default()
    });

    let by_person = record_tool(Tool {
        name: "contacts.dnd.by-person",
        title: "Turn DND on or off for a Contact's own opt-out or opt-in",
        description: "Turns Do Not Disturb on for the Channels a Contact's opt-out covers, or off for the Channel they opted back in to themselves (START after a STOP) unless staff turned it on, as Consent records it (consent.withdraw, consent.record). An opt-out for one address turns nothing on while the Contact has another for that Channel.",
        input: z::object([("id", ID.clone()), ("channels", z::array(z::enumeration(&DND_CHANNELS)).min(1)), ("on", z::boolean()), ("address", z::string().optional())]),
        output: z::object([("id", ID.clone()), ("dnd", z::array(z::string()))]),
        tables: vec!["contacts", "records"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("It is part of the person's own opt-out or opt-in, which stays; contacts.dnd.set turns DND on or off again."),
        principals: vec![
            PrincipalKind::User,
            PrincipalKind::ConnectedAssistant,
            PrincipalKind::InAppAssistant,
            PrincipalKind::Routine,
            PrincipalKind::Workflow,
            PrincipalKind::App,
            PrincipalKind::LiveAiAgent,
            PrincipalKind::WorkflowAiStep,
            PrincipalKind::Import,
            PrincipalKind::Provider,
        ],
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "channels": ["sms"], "on": true })],
        handler: handler(dnd_by_person),
        ..Tool::default()
    });

    vec![erase, erasure, dnd, by_person]
}

pub async fn erasure_pass(platform: &Platform, await_journal: bool) -> Result<(), Error> {
    let open = platform
        .database
        .system(|db: Db| async move {
            rows(
                &db,
                "SELECT e.sub_account_id, e.account_id, e.contact_id, e.object_ids FROM contact_erasures e
         WHERE e.completed_at IS NULL
           AND (NOT $1::boolean OR EXISTS (
             SELECT 1 FROM recovery.journal j
             WHERE j.account_id = e.account_id AND j.event_type = 'contacts.erased' AND j.ref ->> 'contactId' = e.contact_id::text AND j.stored_at IS NOT NULL))
         ORDER BY e.erased_at LIMIT 50",
                &[text(await_journal.to_string())],
            )
            .await
        })
        .await?;
    for e in open {
        let sub_account_id = e.string("sub_account_id");
        let account_id = e.string("account_id");
        let contact_id = e.string("contact_id");
        let mut ids = vec![contact_id.clone()];
        ids.extend(e.value("object_ids").as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
        platform
            .database
            .system(|db: Db| async move {
                let mine = db
                    .execute(
                        "UPDATE contact_erasures SET completed_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND completed_at IS NULL",
                        &[text(&sub_account_id), text(&account_id), text(&contact_id)],
                    )
                    .await?;
                if mine == 0 {
                    return Ok(());
                }
                db.query(
                    "UPDATE activity_log_lines SET
             before = CASE WHEN before IS NULL THEN NULL ELSE '{\"erased\": true}'::jsonb END,
             after = CASE WHEN after IS NULL OR record_kind = 'contact-erasure' THEN after ELSE '{\"erased\": true}'::jsonb END
           WHERE account_id = $1 AND sub_account_id = $2 AND record_id = ANY ($3::uuid[])",
                    &[text(&account_id), text(&sub_account_id), Param::array(&ids)],
                )
                .await?;
                Ok(())
            })
            .await?;
    }
    Ok(())
}

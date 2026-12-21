// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, database_now};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::iso_ms;
use madops_base::record::{
    AGENT_PRINCIPALS, EXAMPLE_ID, ID, LoadedRecord, PLAN_ROOM_CHECK, PRINCIPALS, Place, RecordInfo, RoomKind, SaveOptions, StateChange, Taken, apply_values, can_see, check_required, db_of,
    ensure_tags, find_records, forbidden, hidden_kind_module, hold_records, invalid, lock_owner_change, lock_records, lock_room, not_found, phone_country, place_of, plan_room, record_lines,
    record_tool, remember_visitor_fields, require_plan_room, require_right, require_staff, save_states, seen_ids, state_of, tag_names, take_again, text, unseen_ids,
};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::words::right_in_words;
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::contact::{
    CONTACT_CREATE_TABLES, Extras, add_contact, check_new_values, defs_of, fields_for, link_to_companies, log_new_tag, matched_contact, new_typed, refuse_no_value, replayed_contact, save_contact,
    values_of, visible_contact,
};
use crate::rules::{holders, limit_agent_deletes, load_settings, lock_keyed, lock_values, refuse_duplicates};
use crate::schemas::{CONTACT_TYPES, DND_CHANNELS, addresses, attribution, contact, handle, holders as holders_schema, new_values, postal_address, value_input};
use crate::store::{ContactRow, KIND, describe_typed, handle_key, load_rows, name_of, name_of_typed, read_contact, refuse_hidden, typed_of, without_hidden};
use crate::values::{self, ContactValue, ValueKind, checked_address, checked_date, checked_list, checked_time_zone, checked_value, normalise, primary_of, with_added, with_primary};

const CONTACTS: &str = "contacts";
const PHONE_LOOKUPS: &str = "phone-lookups.list";
const ADDRESS_READERS: [&str; 11] = [
    "conversations.send",
    "conversations.messages.retry",
    "email.send",
    "email.retry",
    "calls.start",
    "voicemail-drops.send",
    "consent.check",
    "consent.dispatch.check",
    "ad-conversions.send",
    "ad-conversions.capture",
    "ad-conversions.retry",
];
const UPSERT_MOVING: &str = "The Contact with this email, phone or handle was being merged or changed while this was sent, and nothing was changed. Send it again.";
const UPDATE_MOVING: &str = "The Contact's emails or phones were being changed while this was saved, and nothing was changed. Send it again.";
const RESTORE_MOVING: &str = "The Contact's emails or phones were being changed while it was restored, and nothing was changed. Restore it again.";

fn blank_name(value: Option<&str>) -> bool {
    value.is_none_or(|v| js::trim(v).is_empty())
}

fn no_first_name(t: &crate::store::Typed) -> bool {
    blank_name(t.first_name.as_deref()) || t.handles.iter().any(|h| Some(&h.value) == t.first_name.as_ref())
}

fn event(ctx: &Ctx, kind: &str, id: &str, data: Value) {
    let mut event = BusinessEventInput::new(kind, data.as_object().cloned().unwrap_or_default());
    event.record_kind = Some(KIND.to_owned());
    event.record_id = Some(id.to_owned());
    ctx.activity.event(event);
}

fn sees(ctx: &Ctx, r: &RecordInfo) -> bool {
    can_see(ctx, Some(&r.id), r.owner_id.as_deref(), &r.follower_ids)
}

async fn lock_at_once(db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    db.query("SAVEPOINT upsert_fill", &[]).await?;
    let args = [text(&place.sub_account_id), text(&place.account_id), text(id)];
    let mut taken = db.query("SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR NO KEY UPDATE NOWAIT", &args).await.map(|_| ());
    if taken.is_ok() {
        taken = db.query("SELECT id FROM contacts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE NOWAIT", &args).await.map(|_| ());
    }
    if let Err(error) = taken {
        db.query("ROLLBACK TO SAVEPOINT upsert_fill", &[]).await?;
        db.query("RELEASE SAVEPOINT upsert_fill", &[]).await?;
        if error.code() == Some("55P03") {
            return Ok(false);
        }
        return Err(error.into());
    }
    db.query("RELEASE SAVEPOINT upsert_fill", &[]).await?;
    Ok(true)
}

fn value_path(kind: ValueKind, _: usize) -> String {
    kind.as_str().to_owned()
}

fn value_key(kind: ValueKind, value: &str) -> String {
    format!("{}:{value}", kind.as_str())
}

fn named_values(input: &Value, country: &str) -> Vec<(ValueKind, String)> {
    let mut out = Vec::new();
    for kind in [ValueKind::Email, ValueKind::Phone] {
        let listed: Vec<String> = input
            .get(&format!("{}s", kind.as_str()))
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |l| l.iter().map(|v| v.get("value").and_then(Value::as_str).unwrap_or("").to_owned()).collect());
        let single = values::text(input.get(kind.as_str()));
        for raw in listed.into_iter().chain(single) {
            if let Some(value) = normalise(kind, &raw, Some(country)) {
                out.push((kind, value));
            }
        }
    }
    out
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value.and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if !ctx.visibility.hidden_fields.is_empty() {
        refuse_hidden(&input, &fields_for(&ctx, db, &place).await?.1, "")?;
    }
    let phones_given = input.get("phones").and_then(Value::as_array).is_some_and(|p| !p.is_empty());
    let country = if input.get("phone").is_some() || phones_given { Some(phone_country(db, &place).await?) } else { None };
    let typed = new_typed(&input, "", country.as_deref())?;
    let owner_id = input.get("ownerId").and_then(Value::as_str).map(str::to_owned);
    if let Some(owner) = &owner_id {
        require_staff(db, &place, owner, "ownerId").await?;
    }
    crate::rules::refuse_duplicates(&ctx, db, &place, &values_of(&typed.emails, &typed.phones, &value_path), &[], None).await?;
    let extras = Extras { owner_id, tags: strings(input.get("tags")), fields: input.get("fields").and_then(Value::as_object).cloned(), attribution: None };
    let id = add_contact(&ctx, db, &place, &typed, extras, "").await?;
    link_to_companies(&ctx, std::slice::from_ref(&id), "contacts").await?;
    read_contact(db, &place, &id, &ctx.visibility).await
}

async fn take_current(ctx: &Ctx, db: &Db, place: &Place, id: &str, named: &[(ValueKind, String)]) -> Result<madops_base::record::LoadedRecord<crate::store::ContactRow>, Error> {
    take_again(
        db,
        UPDATE_MOVING,
        move || async move {
            let unlocked = if named.is_empty() { None } else { load_rows(db, place, &[id.to_owned()], false).await?.remove(id) };
            let had: BTreeSet<String> = unlocked.map_or_else(BTreeSet::new, |row| {
                values_of(&row.typed.emails, &row.typed.phones, &value_path).into_iter().map(|v| value_key(v.kind, &v.value)).collect()
            });
            let fresh: Vec<(ValueKind, String)> = named.iter().filter(|(kind, value)| !had.contains(&value_key(*kind, value))).cloned().collect();
            lock_values(db, place, &fresh).await?;
            let taken = visible_contact(ctx, place, id, true, false).await?;
            let has: BTreeSet<String> = values_of(&taken.row.typed.emails, &taken.row.typed.phones, &value_path).into_iter().map(|v| value_key(v.kind, &v.value)).collect();
            let locked: BTreeSet<String> = fresh.iter().map(|(kind, value)| value_key(*kind, value)).collect();
            let moved = named.iter().any(|(kind, value)| {
                let key = value_key(*kind, value);
                !has.contains(&key) && !locked.contains(&key)
            });
            Ok(if moved { Taken::MovedSince } else { Taken::Done(taken) })
        },
        None,
    )
    .await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let settings = load_settings(db, &place, false).await?;
    let country = phone_country(db, &place).await?;
    let named = if settings.duplicates == "not-allowed" { named_values(&input, &country) } else { Vec::new() };
    let id = input.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let current = take_current(&ctx, db, &place, &id, &named).await?;
    let record = &current.record;
    let row = &current.row;
    let (_, hidden) = fields_for(&ctx, db, &place).await?;
    refuse_hidden(&input, &hidden, "")?;
    if let Some(version) = input.get("version").and_then(Value::as_f64) {
        if version != record.version as f64 {
            let name = name_of_typed(&without_hidden(&typed_of(row).to_json(), &hidden));
            let name = if name.is_empty() { "The Contact".to_owned() } else { name };
            return Err(invalid(
                "version",
                format!(
                    "{name} was changed since version {}: it is now version {}, with {}. Read it again and save your change on top.",
                    js::number_string(version),
                    record.version,
                    describe_typed(&typed_of(row), &hidden)
                ),
            )
            .into());
        }
    }
    let mut next = typed_of(row);
    if let Some(first) = input.get("firstName").and_then(Value::as_str) {
        next.first_name = if first.is_empty() { None } else { Some(first.to_owned()) };
    }
    if input.get("lastName").is_some() {
        next.last_name = values::text(input.get("lastName"));
    }
    if let Some(given) = input.get("type") {
        let given = given.as_str().unwrap_or("");
        if !CONTACT_TYPES.contains(&given) {
            return Err(invalid("type", format!("\"{given}\" is not a type; a Contact is a lead or a customer.")).into());
        }
        next.type_ = given.to_owned();
    }
    if input.get("city").is_some() {
        next.city = values::text(input.get("city"));
    }
    if input.get("companyName").is_some() {
        next.company_name = values::text(input.get("companyName"));
    }
    if input.get("source").is_some() {
        next.source = values::text(input.get("source"));
    }
    if input.get("dateOfBirth").is_some() {
        next.date_of_birth = match values::text(input.get("dateOfBirth")) {
            None => None,
            Some(dob) => Some(checked_date(&dob, "dateOfBirth")?),
        };
    }
    if input.get("timeZone").is_some() {
        next.time_zone = match values::text(input.get("timeZone")) {
            None => None,
            Some(zone) => Some(checked_time_zone(&zone, "timeZone")?),
        };
    }
    if let Some(address) = input.get("address") {
        next.address = if address.is_null() { None } else { Some(checked_address(address, "address")?) };
    }
    if let Some(photo) = input.get("photoFileId") {
        if let Some(file_id) = photo.as_str() {
            let file = db
                .query(
                    "SELECT 1 FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND record_id = $4 AND deleted_at IS NULL",
                    &[text(&place.sub_account_id), text(&place.account_id), text(file_id), text(&record.id)],
                )
                .await?;
            if file.is_empty() {
                return Err(invalid("photoFileId", format!("There is no file {file_id} on {}; upload it with records.files.upload first.", name_of(row))).into());
            }
        }
        next.photo_file_id = photo.as_str().map(str::to_owned);
    }
    let mut paths: BTreeMap<String, String> = BTreeMap::new();
    for kind in [ValueKind::Email, ValueKind::Phone] {
        let key = format!("{}s", kind.as_str());
        let (now, before): (&mut Vec<ContactValue>, &[ContactValue]) = match kind {
            ValueKind::Email => (&mut next.emails, &row.typed.emails),
            ValueKind::Phone => (&mut next.phones, &row.typed.phones),
        };
        if let Some(list) = input.get(&key) {
            let items = list.as_array().cloned().unwrap_or_default();
            *now = checked_list(kind, &items, before, &key, Some(&country))?;
            for (i, v) in now.iter().enumerate() {
                paths.insert(value_key(kind, &v.value), format!("{key}.{i}.value"));
            }
        }
        if input.get(kind.as_str()).is_some() {
            match values::text(input.get(kind.as_str())) {
                None => {
                    *now = now.iter().filter(|v| !v.primary).enumerate().map(|(i, v)| ContactValue { primary: i == 0, ..v.clone() }).collect();
                }
                Some(value) => {
                    let checked = checked_value(kind, &value, kind.as_str(), Some(&country))?;
                    *now = with_primary(now, &checked);
                    paths.insert(value_key(kind, &checked), kind.as_str().to_owned());
                }
            }
        }
    }
    next.email = primary_of(&next.emails);
    next.phone = primary_of(&next.phones);
    refuse_no_value(&next, "")?;
    let path_of = |kind: ValueKind, i: usize| {
        let list = match kind {
            ValueKind::Email => &next.emails,
            ValueKind::Phone => &next.phones,
        };
        let value = list.get(i).map_or("", |v| v.value.as_str());
        paths.get(&value_key(kind, value)).cloned().unwrap_or_else(|| kind.as_str().to_owned())
    };
    check_new_values(&ctx, db, &place, (&row.typed.emails, &row.typed.phones), &next, &path_of, std::slice::from_ref(&record.id), Some(&settings)).await?;

    let (defs, _) = fields_for(&ctx, db, &place).await?;
    let mut shared = state_of(&record.shared());
    if let Some(given) = input.get("fields").and_then(Value::as_object) {
        shared.fields = apply_values(&defs, &record.fields, given, &hidden, "fields")?;
        check_required(&defs, &shared.fields, "fields", Some(&record.fields))?;
    }
    let version = save_contact(&ctx, db, &place, &current, &next, &shared, &defs, None).await?;
    let saved = read_contact(db, &place, &record.id, &ctx.visibility).await?;
    if let Some(keys) = &ctx.visitor_field_keys {
        remember_visitor_fields(db, &place, &saved, keys).await?;
    }
    if version.is_none() {
        return Ok(kept(&ctx, saved));
    }
    event(&ctx, "contacts.updated", &record.id, json!({ "contactId": record.id }));
    Ok(saved)
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or("");
    let found = visible_contact(&ctx, &place, id, false, false).await?;
    let mut contact = crate::store::read_loaded_contact(db, &place, &found, &ctx.visibility).await?;
    let phones: Vec<Value> = contact.get("phones").and_then(Value::as_array).cloned().unwrap_or_default();
    if phones.is_empty() {
        return Ok(contact);
    }
    let asked: Vec<Value> = phones.iter().map(|p| p.get("value").cloned().unwrap_or(Value::Null)).collect();
    let looked = ctx.tools().call(PHONE_LOOKUPS, json!({ "phones": asked })).await?;
    let lookups: Vec<Value> = match looked.into_result() {
        Ok(data) => data.get("lookups").and_then(Value::as_array).cloned().unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let phones: Vec<Value> = phones
        .into_iter()
        .map(|mut p| {
            let lookup = lookups.iter().find(|l| l.get("phone") == p.get("value")).cloned().unwrap_or(Value::Null);
            if let Value::Object(map) = &mut p {
                map.insert("lookup".into(), lookup);
            }
            p
        })
        .collect();
    if let Value::Object(map) = &mut contact {
        map.insert("phones".into(), Value::Array(phones));
    }
    Ok(contact)
}

fn addresses_of(id: &str, row: &ContactRow) -> Value {
    let t = &row.typed;
    json!({
        "id": id,
        "email": t.email,
        "phone": t.phone,
        "emails": values::values_json(&t.emails),
        "phones": values::values_json(&t.phones),
        "handles": t.handles.iter().map(crate::store::ContactHandle::to_json).collect::<Vec<_>>(),
        "dnd": t.dnd,
        "address": t.address.clone().unwrap_or(Value::Null),
        "timeZone": t.time_zone,
    })
}

async fn addresses_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = visible_contact(&ctx, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or(""), false, false).await?;
    Ok(addresses_of(&found.record.id, &found.row))
}

fn unique_strings(value: &Value) -> Vec<String> {
    let set: IndexSet<String> = value.as_array().map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    set.into_iter().collect()
}

async fn addresses_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    if let Some(hidden) = hidden_kind_module(&ctx, &place, KIND).await? {
        return Err(forbidden(format!("Your Role does not allow you to {}.", right_in_words(&hidden, "view")), None).into());
    }
    let db = db_of(&ctx)?;
    let ids = unique_strings(&input["ids"]);
    let found = find_records(db, &place, &ids, false).await?;
    let live: Vec<RecordInfo> = found.into_values().filter(|r| r.kind == KIND && r.deleted_at.is_none()).collect();
    let seen = seen_ids(&ctx, &place, &live).await?;
    let seen_list: Vec<String> = seen.iter().cloned().collect();
    let rows = load_rows(db, &place, &seen_list, false).await?;
    let mut contacts = Vec::new();
    for id in &ids {
        let Some(row) = rows.get(id).filter(|_| seen.contains(id)) else { continue };
        if row.erased_at.is_some() {
            continue;
        }
        contacts.push(addresses_of(id, row));
    }
    Ok(json!({ "contacts": contacts }))
}

async fn holders_find(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let phone = input.get("phone").and_then(Value::as_str);
    let email = input.get("email").and_then(Value::as_str);
    if phone.is_none() == email.is_none() {
        return Err(invalid(if phone.is_none() { "phone" } else { "email" }, "Give a phone or an email, one of them.").into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (kind, value) = match phone {
        Some(phone) => (ValueKind::Phone, checked_value(ValueKind::Phone, phone, "phone", Some(&phone_country(db, &place).await?))?),
        None => (ValueKind::Email, checked_value(ValueKind::Email, email.unwrap_or(""), "email", None)?),
    };
    let held = holders(db, &place, &[(kind.as_str(), value.clone())], &[], false).await?;
    let ids: Vec<String> = held.get(&format!("{}:{value}", kind.as_str())).cloned().unwrap_or_default().into_iter().take(50).collect();
    let rows = load_rows(db, &place, &ids, false).await?;
    let live: Vec<String> = ids.iter().filter(|id| rows.get(*id).is_some_and(|r| r.erased_at.is_none())).cloned().collect();
    let hidden = unseen_ids(&ctx, &place, &live).await?;
    let found: Vec<Value> = live.iter().map(|id| json!({ "id": id, "dnd": rows.get(id).map(|r| r.typed.dnd.clone()).unwrap_or_default(), "seen": !hidden.contains(id) })).collect();
    let contact_id = if found.len() == 1 && found[0]["seen"] == Value::Bool(true) { found[0]["id"].clone() } else { Value::Null };
    Ok(json!({ "holders": found, "contactId": contact_id }))
}

struct Matched {
    held: IndexMap<String, Vec<String>>,
    match_id: Option<String>,
}

async fn upsert_matching(ctx: &Ctx, db: &Db, place: &Place, values: &[(&str, String)], order: &[&str], given: &BTreeMap<&str, String>, by_id: Option<&str>, visitor: bool) -> Result<Matched, Error> {
    let held = holders(db, place, values, &[], false).await?;
    if let Some(id) = by_id {
        return Ok(Matched { held, match_id: Some(id.to_owned()) });
    }
    for kind in order {
        let ids = match given.get(kind) {
            None => Vec::new(),
            Some(value) => held.get(&format!("{kind}:{value}")).cloned().unwrap_or_default(),
        };
        let records = find_records(db, place, &ids, false).await?;
        let seen = ids.iter().find(|id| records.get(*id).is_some_and(|r| visitor || sees(ctx, r)));
        if let Some(seen) = seen {
            return Ok(Matched { held, match_id: Some(seen.clone()) });
        }
    }
    Ok(Matched { held, match_id: None })
}

async fn first_seen(ctx: &Ctx, db: &Db, place: &Place, others: &[String]) -> Result<Option<String>, Error> {
    let records = find_records(db, place, others, false).await?;
    Ok(others.iter().find(|id| records.get(*id).is_some_and(|r| sees(ctx, r))).cloned())
}

async fn upsert(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
    if visitor && ctx.via.is_empty() {
        return Err(forbidden("A visitor adds a Contact only through a page that books or signs them up.", None).into());
    }
    if !ctx.visibility.hidden_fields.is_empty() {
        refuse_hidden(&input, &fields_for(&ctx, db, &place).await?.1, "")?;
    }
    let flag = |key: &str| input.get(key).and_then(Value::as_bool) == Some(true);
    let mut given: BTreeMap<&str, String> = BTreeMap::new();
    let country = if input.get("phone").is_some() { Some(phone_country(db, &place).await?) } else { None };
    for kind in [ValueKind::Email, ValueKind::Phone] {
        if let Some(value) = values::text(input.get(kind.as_str())) {
            given.insert(kind.as_str(), checked_value(kind, &value, kind.as_str(), country.as_deref())?);
        }
    }
    let handle_given = input.get("handle").filter(|h| h.is_object());
    let handle = handle_given.map(|h| crate::store::ContactHandle {
        channel: h.get("channel").and_then(Value::as_str).unwrap_or("").to_owned(),
        value: h.get("value").and_then(Value::as_str).unwrap_or("").to_owned(),
    });
    if let Some(h) = &handle {
        given.insert("handle", handle_key(h));
    }
    let by_id = if visitor && !flag("updatesMatched") && flag("fillBlankName") { input.get("contactId").and_then(Value::as_str).map(str::to_owned) } else { None };
    if let Some(id) = &by_id {
        let found = find_records(db, &place, std::slice::from_ref(id), false).await?;
        if !found.get(id).is_some_and(|r| r.kind == KIND && r.deleted_at.is_none()) {
            return Err(not_found().into());
        }
    }
    if by_id.is_none() && !given.contains_key("email") && !given.contains_key("phone") && handle.is_none() {
        let message = "An upsert matches by email, phone or Channel handle: give one.";
        return Err(ToolError::new(ErrorCode::InvalidInput, message)
            .with_fields(vec![FieldProblem::new("email", message), FieldProblem::new("phone", message), FieldProblem::new("handle", message)])
            .into());
    }
    let settings = load_settings(db, &place, false).await?;
    let order: [&str; 3] = if settings.match_first == "email" { ["email", "phone", "handle"] } else { ["phone", "email", "handle"] };
    let values: Vec<(&str, String)> = order.iter().filter_map(|kind| given.get(kind).filter(|v| !v.is_empty()).map(|v| (*kind, v.clone()))).collect();
    lock_keyed(db, &place, &values).await?;
    let keeps = visitor && !flag("updatesMatched");
    let fill_blank = keeps && flag("fillBlankName");
    let fill_waiting = fill_blank && flag("holdsNoRows");
    let first_name = values::text(input.get("firstName"));
    let last_name = values::text(input.get("lastName"));
    let address = if by_id.is_none() { None } else { input.get("address") };
    let city = if by_id.is_none() { None } else { values::text(input.get("city")) };
    let fills_blank = |id: String| {
        let (first_name, last_name, city) = (first_name.clone(), last_name.clone(), city.clone());
        let place = place.clone();
        async move {
            let rows = load_rows(db, &place, std::slice::from_ref(&id), false).await?;
            Ok::<bool, Error>(rows.get(&id).is_some_and(|row| {
                let t = &row.typed;
                (first_name.is_some() && no_first_name(t))
                    || (last_name.is_some() && blank_name(t.last_name.as_deref()))
                    || (address.is_some() && t.address.is_none())
                    || (city.is_some() && blank_name(t.city.as_deref()))
            }))
        }
    };
    let waited = AtomicBool::new(false);
    let (held, match_id, locked) = take_again(
        db,
        UPSERT_MOVING,
        || async {
            let before = upsert_matching(&ctx, db, &place, &values, &order, &given, by_id.as_deref(), visitor).await?;
            let mut locked = !keeps;
            if let Some(id) = &before.match_id {
                if !keeps {
                    lock_records(db, &place, std::slice::from_ref(id)).await?;
                } else if fill_blank && (first_name.is_some() || last_name.is_some() || address.is_some() || city.is_some()) && fills_blank(id.clone()).await? {
                    if fill_waiting {
                        lock_records(db, &place, std::slice::from_ref(id)).await?;
                        locked = true;
                    } else {
                        locked = lock_at_once(db, &place, id).await?;
                    }
                    if !locked {
                        hold_records(db, &place, std::slice::from_ref(id)).await?;
                        if !waited.swap(true, Ordering::SeqCst) {
                            return Ok(Taken::MovedSince);
                        }
                    }
                } else {
                    hold_records(db, &place, std::slice::from_ref(id)).await?;
                }
            }
            let after = upsert_matching(&ctx, db, &place, &values, &order, &given, by_id.as_deref(), visitor).await?;
            Ok(if after.match_id == before.match_id { Taken::Done((after.held, after.match_id, locked)) } else { Taken::MovedSince })
        },
        None,
    )
    .await?;
    let names_only = keeps && match_id.is_some() && locked;
    if let (true, Some(id), false) = (keeps, &match_id, locked) {
        event(&ctx, "contacts.upserted", id, json!({ "contactId": id, "result": "matched" }));
        return Ok(json!({ "result": "updated", "contact": read_contact(db, &place, id, &ctx.visibility).await?, "skipped": [] }));
    }
    let Some(match_id) = match_id else {
        let by_handle = match &handle {
            Some(h) if !(!h.value.is_empty() && h.value.chars().all(|c| c.is_ascii_digit())) => h.value.clone(),
            _ => String::new(),
        };
        let mut shaped = input.as_object().cloned().unwrap_or_default();
        let first = first_name.clone().unwrap_or_else(|| if !given.contains_key("email") && !given.contains_key("phone") { by_handle } else { String::new() });
        shaped.insert("firstName".into(), Value::String(first));
        let typed = new_typed(&Value::Object(shaped), "", country.as_deref())?;
        refuse_duplicates(&ctx, db, &place, &values_of(&typed.emails, &typed.phones, &value_path), &[], Some(&settings)).await?;
        let extras = Extras {
            owner_id: None,
            tags: strings(input.get("tags")),
            fields: input.get("fields").and_then(Value::as_object).cloned(),
            attribution: input.get("attribution").filter(|a| a.is_object()).cloned(),
        };
        let id = add_contact(&ctx, db, &place, &typed, extras, "").await?;
        link_to_companies(&ctx, std::slice::from_ref(&id), "contacts").await?;
        return Ok(json!({ "result": "created", "contact": read_contact(db, &place, &id, &ctx.visibility).await?, "skipped": [] }));
    };

    require_right(&ctx, &place, CONTACTS, RoleAction::Edit, "updating a matching Contact").await?;
    let current = if visitor { matched_contact(&ctx, &place, &match_id).await? } else { visible_contact(&ctx, &place, &match_id, true, false).await? };
    let record = &current.record;
    let mut next = typed_of(&current.row);
    let unproven = visitor || flag("unproven") || ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent;
    if names_only {
        if first_name.is_some() && no_first_name(&next) {
            next.first_name = first_name.clone();
        }
        if last_name.is_some() && blank_name(next.last_name.as_deref()) {
            next.last_name = last_name.clone();
        }
        if let Some(address) = address {
            if next.address.is_none() {
                next.address = Some(checked_address(address, "address")?);
            }
        }
        if city.is_some() && blank_name(next.city.as_deref()) {
            next.city = city.clone();
        }
        let (defs, _) = fields_for(&ctx, db, &place).await?;
        let saved = save_contact(&ctx, db, &place, &current, &next, &state_of(&record.shared()), &defs, None).await?;
        event(&ctx, "contacts.upserted", &record.id, json!({ "contactId": record.id, "result": if saved.is_none() { "matched" } else { "updated" } }));
        return Ok(json!({ "result": "updated", "contact": read_contact(db, &place, &record.id, &ctx.visibility).await?, "skipped": [] }));
    }
    let blanks_only = flag("blanksOnly");
    let set = |next: &mut crate::store::Typed, key: &str| {
        let Some(t) = values::text(input.get(key)) else { return };
        if blanks_only {
            let blank = match key {
                "firstName" => no_first_name(next),
                "lastName" => blank_name(next.last_name.as_deref()),
                "city" => blank_name(next.city.as_deref()),
                "companyName" => blank_name(next.company_name.as_deref()),
                _ => blank_name(next.source.as_deref()),
            };
            if !blank {
                return;
            }
        }
        let slot = match key {
            "firstName" => &mut next.first_name,
            "lastName" => &mut next.last_name,
            "city" => &mut next.city,
            "companyName" => &mut next.company_name,
            _ => &mut next.source,
        };
        *slot = Some(t);
    };
    set(&mut next, "firstName");
    set(&mut next, "lastName");
    set(&mut next, "city");
    set(&mut next, "companyName");
    if !blanks_only && (!unproven || next.source.as_deref().is_none_or(str::is_empty)) {
        set(&mut next, "source");
    }
    if let Some(kind) = input.get("type").and_then(Value::as_str) {
        next.type_ = kind.to_owned();
    }
    if let Some(dob) = values::text(input.get("dateOfBirth")) {
        next.date_of_birth = Some(checked_date(&dob, "dateOfBirth")?);
    }
    if let Some(zone) = values::text(input.get("timeZone")) {
        next.time_zone = Some(checked_time_zone(&zone, "timeZone")?);
    }
    if let Some(address) = input.get("address") {
        next.address = Some(checked_address(address, "address")?);
    }
    let mut skipped: Vec<Value> = Vec::new();
    for kind in [ValueKind::Email, ValueKind::Phone] {
        let Some(value) = given.get(kind.as_str()) else { continue };
        let list = match kind {
            ValueKind::Email => &mut next.emails,
            ValueKind::Phone => &mut next.phones,
        };
        if list.iter().any(|v| &v.value == value) {
            continue;
        }
        if unproven && !list.is_empty() {
            continue;
        }
        let others: Vec<String> = held.get(&format!("{}:{value}", kind.as_str())).cloned().unwrap_or_default().into_iter().filter(|id| id != &record.id).collect();
        if !others.is_empty() {
            if let Some(seen) = first_seen(&ctx, db, &place, &others).await? {
                if !unproven {
                    skipped.push(json!({ "field": kind.as_str(), "heldBy": seen }));
                }
            }
            continue;
        }
        *list = with_added(list, value);
    }
    if let (false, Some(h), Some(key)) = (unproven, &handle, given.get("handle")) {
        if !next.handles.iter().any(|x| &handle_key(x) == key) {
            let others: Vec<String> = held.get(&format!("handle:{key}")).cloned().unwrap_or_default().into_iter().filter(|id| id != &record.id).collect();
            if others.is_empty() {
                next.handles.push(h.clone());
            } else if let Some(seen) = first_seen(&ctx, db, &place, &others).await? {
                skipped.push(json!({ "field": "handle", "heldBy": seen }));
            }
        }
    }
    next.email = primary_of(&next.emails);
    next.phone = primary_of(&next.phones);

    let (defs, hidden) = fields_for(&ctx, db, &place).await?;
    let mut shared = state_of(&record.shared());
    let filled: Map<String, Value> = input
        .get("fields")
        .and_then(Value::as_object)
        .map(|f| f.iter().filter(|(_, v)| !v.is_null() && v.as_str() != Some("")).map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    shared.fields = apply_values(&defs, &record.fields, &filled, &hidden, "fields")?;
    check_required(&defs, &shared.fields, "fields", Some(&record.fields))?;
    let names = tag_names(&strings(input.get("tags")).unwrap_or_default(), "tags")?;
    if !names.is_empty() {
        let tags = ensure_tags(db, &place, &names, &mut |tag| log_new_tag(&ctx, tag)).await?;
        let mut ids: Vec<String> = shared.tag_ids.clone();
        for tag in tags {
            if !ids.contains(&tag.id) {
                ids.push(tag.id);
            }
        }
        ids.sort_by(|a, b| js::cmp16(a, b));
        shared.tag_ids = ids;
    }
    let saved = save_contact(&ctx, db, &place, &current, &next, &shared, &defs, None).await?;
    event(&ctx, "contacts.upserted", &record.id, json!({ "contactId": record.id, "result": if saved.is_none() { "matched" } else { "updated" } }));
    Ok(json!({ "result": "updated", "contact": read_contact(db, &place, &record.id, &ctx.visibility).await?, "skipped": skipped }))
}

async fn delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or("").to_owned();
    lock_owner_change(db, &place, std::slice::from_ref(&id)).await?;
    let found = visible_contact(&ctx, &place, &id, true, true).await?;
    let record = found.record;
    if record.deleted_at.is_some() {
        return Ok(kept(&ctx, read_contact(db, &place, &record.id, &ctx.visibility).await?));
    }
    limit_agent_deletes(&ctx, db, &place).await?;
    let mut next = state_of(&record.shared());
    next.deleted_at = Some(iso_ms(database_now(db).await?));
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &defs_of(&[]), SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    event(&ctx, "contacts.deleted", &record.id, json!({ "contactId": record.id }));
    read_contact(db, &place, &record.id, &ctx.visibility).await
}

fn keys_of(row: &ContactRow) -> Vec<(ValueKind, String)> {
    values_of(&row.typed.emails, &row.typed.phones, &value_path).into_iter().map(|v| (v.kind, v.value)).collect()
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or("").to_owned();
    let settings = load_settings(db, &place, false).await?;
    let strict = settings.duplicates == "not-allowed";
    let current: LoadedRecord<ContactRow> = take_again(
        db,
        RESTORE_MOVING,
        || async {
            let unlocked = if strict { load_rows(db, &place, std::slice::from_ref(&id), false).await?.remove(&id) } else { None };
            let values = unlocked.as_ref().map(keys_of).unwrap_or_default();
            lock_values(db, &place, &values).await?;
            lock_room(db, &place.sub_account_id, RoomKind::Contact).await?;
            lock_owner_change(db, &place, std::slice::from_ref(&id)).await?;
            let current = visible_contact(&ctx, &place, &id, true, true).await?;
            let locked: BTreeSet<String> = values.iter().map(|(kind, value)| value_key(*kind, value)).collect();
            Ok(if strict && keys_of(&current.row).iter().any(|(kind, value)| !locked.contains(&value_key(*kind, value))) { Taken::MovedSince } else { Taken::Done(current) })
        },
        None,
    )
    .await?;
    let (record, row) = (current.record, current.row);
    if record.deleted_at.is_none() {
        return Ok(kept(&ctx, read_contact(db, &place, &record.id, &ctx.visibility).await?));
    }
    if strict {
        let asked: Vec<(&str, String)> = keys_of(&row).into_iter().map(|(kind, value)| (kind.as_str(), value)).collect();
        let held = holders(db, &place, &asked, std::slice::from_ref(&record.id), false).await?;
        if let Some((key, ids)) = held.first() {
            let holder = ids.first().cloned().unwrap_or_default();
            let records = find_records(db, &place, std::slice::from_ref(&holder), false).await?;
            let named = match records.get(&holder) {
                Some(seen) if sees(&ctx, seen) => {
                    let rows = load_rows(db, &place, std::slice::from_ref(&holder), false).await?;
                    format!("{} ({holder})", name_of(rows.get(&holder).unwrap_or(&row)))
                }
                _ => "a live Contact".to_owned(),
            };
            let what = key.split(':').next().unwrap_or("value");
            return Err(invalid(
                "id",
                format!("{} cannot come back while {named} holds the same {what} and duplicates are not allowed. Preview a merge of the two with contacts.merge.preview instead.", name_of(&row)),
            )
            .into());
        }
    }
    require_plan_room(&ctx, RoomKind::Contact, "id").await?;
    let mut next = state_of(&record.shared());
    next.deleted_at = None;
    let lines = save_states(db, &place, &[StateChange { record: record.clone(), next }], &defs_of(&[]), SaveOptions::default()).await?;
    record_lines(&ctx, &lines, None);
    event(&ctx, "contacts.restored", &record.id, json!({ "contactId": record.id }));
    read_contact(db, &place, &record.id, &ctx.visibility).await
}

async fn match_contact(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.via.is_empty() {
        return Err(forbidden("A visitor finds a Contact only through a page that names them.", None).into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let country = phone_country(db, &place).await?;
    let mut given: BTreeMap<&str, String> = BTreeMap::new();
    for kind in [ValueKind::Email, ValueKind::Phone] {
        let Some(value) = values::text(input.get(kind.as_str())) else { continue };
        match checked_value(kind, &value, kind.as_str(), Some(&country)) {
            Ok(checked) => {
                given.insert(kind.as_str(), checked);
            }
            Err(error) if error.code == ErrorCode::InvalidInput => {}
            Err(error) => return Err(error.into()),
        }
    }
    let settings = load_settings(db, &place, false).await?;
    let order: [&str; 2] = if settings.match_first == "email" { ["email", "phone"] } else { ["phone", "email"] };
    let values: Vec<(&str, String)> = order.iter().filter_map(|kind| given.get(kind).filter(|v| !v.is_empty()).map(|v| (*kind, v.clone()))).collect();
    if values.is_empty() {
        return Ok(json!({ "contactId": null }));
    }
    let matching = || async {
        let held = holders(db, &place, &values, &[], false).await?;
        for (kind, value) in &values {
            if let Some(id) = held.get(&format!("{kind}:{value}")).and_then(|ids| ids.first()) {
                return Ok::<Option<String>, Error>(Some(id.clone()));
            }
        }
        Ok(None)
    };
    let contact_id = take_again(
        db,
        UPSERT_MOVING,
        || async {
            let Some(before) = matching().await? else { return Ok(Taken::Done(None)) };
            hold_records(db, &place, std::slice::from_ref(&before)).await?;
            Ok(if matching().await?.as_ref() == Some(&before) { Taken::Done(Some(before)) } else { Taken::MovedSince })
        },
        None,
    )
    .await?;
    Ok(json!({ "contactId": contact_id }))
}

async fn upsert_holders(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let country = phone_country(db, &place).await?;
    let mut values: Vec<(ValueKind, String)> = Vec::new();
    for (kind, key) in [(ValueKind::Email, "emails"), (ValueKind::Phone, "phones")] {
        for raw in input.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if let Some(value) = normalise(kind, raw, Some(&country)) {
                values.push((kind, value));
            }
        }
    }
    lock_values(db, &place, &values).await?;
    plan_room(&ctx, RoomKind::Contact, None).await?;
    let asked: Vec<(&str, String)> = values.iter().map(|(kind, value)| (kind.as_str(), value.clone())).collect();
    let found = holders(db, &place, &asked, &[], false).await?;
    let ids: IndexSet<String> = found.into_values().flatten().collect();
    Ok(json!({ "ids": ids.into_iter().collect::<Vec<_>>() }))
}


fn replay() -> Option<Arc<dyn Fn(Value, Ctx, Value) -> madops_base::tool::BoxFuture<Result<Value, Error>> + Send + Sync>> {
    Some(Arc::new(|saved, ctx, _input| Box::pin(replayed_contact(ctx, saved))))
}

pub fn core_tools() -> Vec<Tool> {
    let mut create_input = new_values();
    create_input.extend([
        ("emails", z::array(value_input()).max(20).optional().describe("All email addresses with labels and primary, instead of email.")),
        ("phones", z::array(value_input()).max(20).optional().describe("All phone numbers with labels and primary, instead of phone.")),
        ("dnd", z::array(z::enumeration(&DND_CHANNELS)).optional().describe("Channels on which to block outbound contact from creation.")),
        ("tags", z::array(z::string()).optional()),
        ("ownerId", ID.clone().optional()),
    ]);
    let create = record_tool(Tool {
        name: "contacts.create",
        title: "Add a Contact",
        description: "Use this to add a Contact with a name, an email or a phone (at least one of them). When the Sub-account doesn't allow duplicates, an email or phone another Contact already has is refused.",
        input: z::object(create_input),
        output: contact(),
        answer_replay: replay(),
        tables: CONTACT_CREATE_TABLES.to_vec(),
        action_class: ActionClass::Reversible,
        permission: Permission { module: CONTACTS, action: RoleAction::Create },
        includes: vec![PLAN_ROOM_CHECK],
        examples: vec![
            json!({ "firstName": "Ada", "lastName": "Lovelace", "email": "ada@example.com", "phone": "+12025550143" }),
            json!({ "firstName": "Bob", "phone": "(202) 555-0199", "type": "customer", "city": "Paris", "tags": ["vip"] }),
        ],
        mcp_core: true,
        handler: handler(create),
        ..Tool::default()
    });

    let update = record_tool(Tool {
        name: "contacts.update",
        title: "Edit a Contact",
        description: "Use this to change a Contact's name, emails, phones, type or custom fields (id from contacts.list). email and phone replace only the primary value; emails and phones replace the whole list.",
        input: z::object([
            ("id", ID.clone()),
            ("version", z::big_whole_number().optional().describe("The version you saw; a newer stored version refuses the save.")),
            ("firstName", z::string().trim().max(200).optional()),
            ("lastName", z::string().max(200).nullable().optional()),
            ("email", z::string().max(320).optional().describe("Replaces the primary email.")),
            ("phone", z::string().max(40).optional().describe("Replaces the primary phone.")),
            ("emails", z::array(value_input()).max(20).optional()),
            ("phones", z::array(value_input()).max(20).optional()),
            ("type", z::string().optional().describe("lead or customer")),
            ("city", z::string().max(200).nullable().optional()),
            ("companyName", z::string().max(200).nullable().optional()),
            ("dateOfBirth", z::string().nullable().optional()),
            ("photoFileId", ID.clone().nullable().optional().describe("One of the Contact's own files, from records.files.upload.")),
            ("address", postal_address().nullable().optional()),
            ("timeZone", z::string().nullable().optional()),
            ("source", z::string().max(200).nullable().optional()),
            ("fields", z::record(z::string(), z::unknown()).optional().describe("Custom field values by key; null clears one.")),
        ]),
        output: contact(),
        answer_replay: replay(),
        tables: vec!["records", "contacts", "contact_values", "record_state", "custom_field_index"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: CONTACTS, action: RoleAction::Edit },
        principals: AGENT_PRINCIPALS.to_vec(),
        examples: vec![json!({ "id": EXAMPLE_ID, "city": "Paris" }), json!({ "id": EXAMPLE_ID, "type": "customer" })],
        mcp_core: true,
        handler: handler(update),
        ..Tool::default()
    });

    let get = record_tool(Tool {
        name: "contacts.get",
        title: "Read a Contact",
        description: "Use this to read one Contact by its id (from contacts.list or records.search): its name, emails, phones, owner, followers, tags and custom fields.",
        input: z::object([("id", ID.clone())]),
        output: contact(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: CONTACTS, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        mcp_core: true,
        handler: handler(get),
        ..Tool::default()
    });

    let addresses_get = record_tool(Tool {
        name: "contacts.addresses.get",
        title: "Read a Contact's addresses for a send",
        description: "A Contact's emails, phones, Channel handles, Do Not Disturb, postal address and time zone, for a tool that sends to them or checks their consent; it runs only inside those tools, and they never show the values to their caller. A Contact the caller may not see, or in the trash, is not found, as on contacts.get.",
        input: z::object([("id", ID.clone())]),
        output: addresses(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: CONTACTS, action: RoleAction::View },
        principals: AGENT_PRINCIPALS.to_vec(),
        nested_in: Some(ADDRESS_READERS.iter().copied().chain(["calls.native-dial.place"]).collect()),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(addresses_get),
        ..Tool::default()
    });

    let addresses_list = record_tool(Tool {
        name: "contacts.addresses.list",
        title: "Read many Contacts' addresses for a check",
        description: "As contacts.addresses.get, for up to 1,000 Contacts at once: each one's emails, phones, Channel handles, Do Not Disturb, postal address and time zone, for a tool that checks their consent; it runs only inside those tools. A Contact the caller may not see, or in the trash, is left out, as contacts.get would not find it.",
        input: z::object([("ids", z::array(ID.clone()).min(1).max(1000))]),
        output: z::object([("contacts", z::array(addresses()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: CONTACTS, action: RoleAction::View },
        principals: AGENT_PRINCIPALS.to_vec(),
        nested_in: Some(vec!["consent.check.many"]),
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(addresses_list),
        ..Tool::default()
    });

    let holders_find = record_tool(Tool {
        name: "contacts.holders.find",
        title: "Find the Contacts holding an address for a send",
        description: "The live Contacts holding an email or a phone (oldest first, at most 50), each with its Do Not Disturb and whether the caller may see it, and contactId: the one Contact holding it, when there is exactly one and the caller may see it (else null). For a tool that sends to an address or checks its consent; it runs only inside those tools, and they never show it to their caller. A phone without a country code takes the Sub-account's country.",
        input: z::object([("phone", z::string().trim().min(1).max(64).optional()), ("email", z::string().trim().min(1).max(320).optional())]),
        output: holders_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: CONTACTS, action: RoleAction::View },
        principals: AGENT_PRINCIPALS.to_vec(),
        nested_in: Some(ADDRESS_READERS.to_vec()),
        examples: vec![json!({ "phone": "+12025550143" }), json!({ "email": "ada@example.com" })],
        handler: handler(holders_find),
        ..Tool::default()
    });

    let mut upsert_input: Vec<(&str, z::Schema)> = new_values().into_iter().map(|(key, schema)| if key == "firstName" { (key, z::string().max(200).optional()) } else { (key, schema) }).collect();
    upsert_input.extend([
        ("tags", z::array(z::string()).optional()),
        ("handle", handle().optional().describe("A Channel's own id for the Contact, matched after the email and phone.")),
        ("updatesMatched", z::boolean().optional()),
        ("attribution", attribution().partial().optional()),
        ("unproven", z::boolean().optional()),
        ("fillBlankName", z::boolean().optional()),
        ("contactId", z::platform_field(ID.clone()).optional()),
        ("holdsNoRows", z::boolean().optional()),
        ("blanksOnly", z::boolean().optional()),
    ]);
    let upsert = record_tool(Tool {
        name: "contacts.upsert",
        title: "Add or update a Contact by email, phone or Channel handle",
        description: "Finds the Contact holding the email or phone, in the Sub-account's matching order, then the Channel handle, and updates it; adds a new Contact when none matches. A handle alone (a Telegram username, a live-chat visitor) is enough for a Contact a message makes. Empty values never blank stored ones, tags are added, not replaced, and a value another Contact holds is left out and named in skipped. A visitor's page changes no Contact it matches, unless it updates what it matches (a form, updatesMatched): then only an email or phone the Contact lacks is added, never one it has. A page that keeps what it matches and passes fillBlankName gives the Contact a first or last name given where it has none, never over one it has, and keeps its source; a page that knows the Contact from a link made for them names it by contactId instead of matching, and fills its blank address and city too: only at once, while another call has the Contact, unless the page holds no rows of its own (holdsNoRows), which waits for it so the name always lands. With blanksOnly a Contact it matches takes a name, city or company only where it has none, and keeps its source.",
        input: z::object(upsert_input),
        output: z::object([
            ("result", z::enumeration(&["created", "updated"])),
            ("contact", contact()),
            ("skipped", z::array(z::object([("field", z::string()), ("heldBy", ID.clone())]))),
        ]),
        answer_replay: Some(Arc::new(|mut saved: Value, ctx: Ctx, _input: Value| {
            Box::pin(async move {
                let contact = replayed_contact(ctx, saved.get("contact").cloned().unwrap_or(Value::Null)).await?;
                if let Value::Object(map) = &mut saved {
                    map.insert("contact".into(), contact);
                }
                Ok(saved)
            })
        })),
        tables: vec!["records", "contacts", "contact_values", "record_state", "record_tags", "tags", "custom_field_index"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: CONTACTS, action: RoleAction::Create },
        includes: vec![PLAN_ROOM_CHECK],
        examples: vec![
            json!({ "email": "cy@example.com", "firstName": "Cy" }),
            json!({ "phone": "+12025550123", "tags": ["webinar"] }),
            json!({ "handle": { "channel": "telegram", "value": "cy_tg" } }),
        ],
        principals: PRINCIPALS.iter().copied().chain([PrincipalKind::Provider, PrincipalKind::Visitor]).collect(),
        handler: handler(upsert),
        ..Tool::default()
    });

    let upsert_holders = record_tool(Tool {
        name: "contacts.upsert.holders",
        title: "Reserve matching values for a batch of Contact upserts",
        description: "For adding prospects to the CRM. Takes the batch's email and phone locks at once and finds the live Contacts that might match. The calling tool uses the ids only to take Record locks. Each upsert still checks the caller's rights and field visibility.",
        input: z::object([("emails", z::array(z::string().max(320)).max(100)), ("phones", z::array(z::string().max(40)).max(100))]),
        output: z::object([("ids", z::array(ID.clone()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: CONTACTS, action: RoleAction::Create },
        nested_in: Some(vec!["prospects.add-to-crm"]),
        includes: vec![PLAN_ROOM_CHECK],
        examples: vec![json!({ "emails": ["cy@example.com"], "phones": [] })],
        handler: handler(upsert_holders),
        ..Tool::default()
    });

    let matcher = record_tool(Tool {
        name: "contacts.match",
        title: "Find the Contact holding an email or phone, adding none",
        description: "For a visitor's page that names who the visitor is and must never add or change a Contact (an outside website's identify): the live Contact holding the email, else the phone, in the Sub-account's matching order, or null. It adds no Contact, changes none and answers only an id, so its page can answer the same whether one was found or not. The Contact found is held (records before rows) for what the page then writes. Only nested in such a page's tool.",
        input: z::object([("email", z::string().max(320).optional()), ("phone", z::string().max(40).optional())]),
        output: z::object([("contactId", ID.clone().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: CONTACTS, action: RoleAction::View },
        principals: vec![PrincipalKind::Visitor],
        examples: vec![json!({ "email": "cy@example.com" })],
        handler: handler(match_contact),
        ..Tool::default()
    });

    let remove = record_tool(Tool {
        name: "contacts.delete",
        title: "Delete a Contact",
        description: "Moves a Contact, with its notes, files, links and timeline, to the trash, where it can be restored for 30 days. It leaves lists and search at once. Opt-outs stay with the phone number or email.",
        input: z::object([("id", ID.clone())]),
        output: contact(),
        answer_replay: replay(),
        tables: vec!["records"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: CONTACTS, action: RoleAction::Delete },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(delete),
        ..Tool::default()
    });

    let restore = record_tool(Tool {
        name: "contacts.restore",
        title: "Restore a Contact",
        description: "Brings a Contact back from the trash with its fields, tags, notes, files, links and timeline. Refused when duplicates are not allowed and a live Contact now holds the same email or phone; merge them instead. It never lifts an opt-out.",
        input: z::object([("id", ID.clone())]),
        output: contact(),
        answer_replay: replay(),
        tables: vec!["records"],
        includes: vec![PLAN_ROOM_CHECK],
        action_class: ActionClass::Reversible,
        permission: Permission { module: CONTACTS, action: RoleAction::Delete },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(restore),
        ..Tool::default()
    });

    vec![create, get, addresses_get, addresses_list, holders_find, update, upsert, upsert_holders, matcher, remove, restore]
}

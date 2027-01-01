// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, ToolError};
use madops_base::indexmap::IndexMap;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::attachments::{Attachments, set_attachments};
use madops_base::record::{
    FieldDef, LoadFields, LoadedRecord, PLAN_ROOM_CHECK, Place, Put, RecordInfo, RecordTable, RecordUndoTarget, Restored, RestoredMany, RoomKind, SaveOptions, SharedState, StateChange, UndoItem,
    UndoLine, bump_versions, contact_display_name, find_records, hidden_keys, invalid, load_fields, lock_records, lock_room, plan_room, row_snapshot, save_states, state_of, tag_out, tags_by_ids,
    text, unconfirmed_addresses, values_by_key,
};
use madops_base::shared::with_other_forms;
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};

use crate::contact::defs_of;
use crate::rules::{held_message, holders, load_settings, lock_values};
use crate::score::{move_score_events, move_score_events_back, read_score, score_in, score_snapshot, take_back};
use crate::values::{ContactValue, ValueKind, values_from, values_json};
use madops_base::json::string_of as snapshot_text;
use madops_base::json::string_of as string;

pub const KIND: &str = "contact";

#[derive(Clone, Debug, PartialEq)]
pub struct ContactHandle {
    pub channel: String,
    pub value: String,
    pub username: Option<String>,
}

impl ContactHandle {
    pub fn read(value: &Value) -> Self {
        let of = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Self { channel: of("channel").unwrap_or_default(), value: of("value").unwrap_or_default(), username: of("username") }
    }

    pub fn given(value: &Value) -> Self {
        let mut handle = Self::read(value);
        if handle.username.is_none() && !matches!(handle.channel.as_str(), "facebook" | "instagram" | "live-chat") {
            handle.username = Some(handle.value.clone());
        }
        handle
    }

    pub fn to_json(&self) -> Value {
        let mut out = json!({ "channel": self.channel, "value": self.value });
        if let Some(username) = &self.username {
            out["username"] = json!(username);
        }
        out
    }
}

pub fn handle_key(h: &ContactHandle) -> String {
    format!("{}:{}", h.channel, h.value)
}

fn handles_from(value: &Value) -> Vec<ContactHandle> {
    value.as_array().map_or_else(Vec::new, |items| items.iter().map(ContactHandle::read).collect())
}

fn handles_json(list: &[ContactHandle]) -> Value {
    Value::Array(list.iter().map(ContactHandle::to_json).collect())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Typed {
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub emails: Vec<ContactValue>,
    pub phones: Vec<ContactValue>,
    pub handles: Vec<ContactHandle>,
    pub type_: String,
    pub city: Option<String>,
    pub company_name: Option<String>,
    pub date_of_birth: Option<String>,
    pub photo_file_id: Option<String>,
    pub address: Option<Value>,
    pub time_zone: Option<String>,
    pub source: Option<String>,
    pub dnd: Vec<String>,
    pub confirmed: Vec<String>,
}

impl Typed {
    pub fn addresses(&self) -> impl Iterator<Item = &String> {
        self.emails.iter().chain(&self.phones).map(|v| &v.value)
    }

    pub fn unconfirmed(&self) -> Vec<String> {
        self.addresses().filter(|a| !self.confirmed.contains(a)).cloned().collect()
    }

    pub fn confirm_added(&mut self, before: &Typed) {
        let added: Vec<String> = self.addresses().filter(|a| !before.addresses().any(|had| had == *a)).cloned().collect();
        self.confirmed.extend(added);
    }

    pub fn to_json(&self) -> Value {
        json!({
            "firstName": self.first_name,
            "lastName": self.last_name,
            "email": self.email,
            "phone": self.phone,
            "emails": values_json(&self.emails),
            "phones": values_json(&self.phones),
            "handles": handles_json(&self.handles),
            "type": self.type_,
            "city": self.city,
            "companyName": self.company_name,
            "dateOfBirth": self.date_of_birth,
            "photoFileId": self.photo_file_id,
            "address": self.address.clone().unwrap_or(Value::Null),
            "timeZone": self.time_zone,
            "source": self.source,
            "dnd": self.dnd,
            "unconfirmed": self.unconfirmed(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContactRow {
    pub id: String,
    pub typed: Typed,
    pub erased_at: Option<String>,
    pub last_activity_at: Option<String>,
    pub attribution: Value,
    pub email_status: Option<String>,
    pub email_checked_at: Option<String>,
    pub engagement_score: Value,
}

const COLUMNS: &str = "id, first_name, last_name, email, phone, emails, phones, handles, type, city, company_name, to_char(date_of_birth, 'YYYY-MM-DD') AS date_of_birth,
  photo_file_id, address, time_zone, source, dnd, erased_at, last_activity_at, attribution, email_status, email_checked_at,
  coalesce((SELECT s.score FROM contact_scores s WHERE s.sub_account_id = tt.sub_account_id AND s.account_id = tt.account_id AND s.contact_id = tt.id), 0) AS engagement_score,
  (SELECT jsonb_agg(v.value) FROM contact_values v WHERE v.sub_account_id = tt.sub_account_id AND v.account_id = tt.account_id AND v.contact_id = tt.id AND v.confirmed) AS confirmed";

fn columns() -> String {
    COLUMNS.to_owned()
}

pub(crate) fn strings(value: &Value) -> Option<Vec<String>> {
    value.as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn to_row(row: &Value) -> ContactRow {
    let get = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
    ContactRow {
        id: string(row, "id").unwrap_or_default(),
        typed: Typed {
            first_name: string(row, "first_name"),
            last_name: string(row, "last_name"),
            email: string(row, "email"),
            phone: string(row, "phone"),
            emails: values_from(&get("emails")),
            phones: values_from(&get("phones")),
            handles: handles_from(&get("handles")),
            type_: string(row, "type").unwrap_or_default(),
            city: string(row, "city"),
            company_name: string(row, "company_name"),
            date_of_birth: string(row, "date_of_birth"),
            photo_file_id: string(row, "photo_file_id"),
            address: Some(get("address")).filter(|a| !a.is_null()),
            time_zone: string(row, "time_zone"),
            source: string(row, "source"),
            dnd: strings(&get("dnd")).unwrap_or_default(),
            confirmed: strings(&get("confirmed")).unwrap_or_default(),
        },
        erased_at: string(row, "erased_at"),
        last_activity_at: string(row, "last_activity_at"),
        attribution: get("attribution"),
        email_status: string(row, "email_status"),
        email_checked_at: string(row, "email_checked_at"),
        engagement_score: get("engagement_score"),
    }
}

pub fn typed_of(row: &ContactRow) -> Typed {
    row.typed.clone()
}

pub static CONTACT_TABLE: RecordTable<ContactRow> = RecordTable { table: "contacts", columns, convert: to_row };

pub async fn load_rows(db: &Db, place: &Place, ids: &[String], lock: bool) -> Result<BTreeMap<String, ContactRow>, Error> {
    Ok(CONTACT_TABLE.load(db, place, ids, lock).await?.into_iter().collect())
}

fn opt(value: &Option<String>) -> Param {
    value.as_ref().map_or(Param::Null, |v| Param::Text(v.clone()))
}

fn params(place: &Place, id: &str, t: &Typed) -> Vec<Param> {
    vec![
        text(&place.sub_account_id),
        text(&place.account_id),
        text(id),
        match &t.first_name {
            Some(name) if !madops_base::shared::js::trim(name).is_empty() => text(name),
            _ => Param::Null,
        },
        opt(&t.last_name),
        opt(&t.email),
        opt(&t.phone),
        Param::json(&values_json(&t.emails)),
        Param::json(&values_json(&t.phones)),
        text(&t.type_),
        opt(&t.city),
        opt(&t.company_name),
        opt(&t.date_of_birth),
        opt(&t.photo_file_id),
        t.address.as_ref().map_or(Param::Null, Param::json),
        opt(&t.time_zone),
        opt(&t.source),
        Param::array(&t.dnd),
        Param::json(&handles_json(&t.handles)),
    ]
}

pub async fn insert_contact(db: &Db, place: &Place, id: &str, t: &Typed, came_from: &Value) -> Result<RecordInfo, Error> {
    let mut params = params(place, id, t);
    params.push(if came_from.is_null() { Param::Null } else { Param::json(came_from) });
    let made = CONTACT_TABLE
        .insert(
            db,
            "(sub_account_id, account_id, id, first_name, last_name, email, phone, emails, phones, type, city, company_name,
       date_of_birth, photo_file_id, address, time_zone, source, dnd, handles, attribution)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20)",
            &params,
        )
        .await?;
    put_values(db, place, &[(id, t)]).await?;
    made.into_iter().next().ok_or_else(|| Error::other("a new Contact has no identity row"))
}

pub async fn write_typed(db: &Db, place: &Place, id: &str, t: &Typed) -> Result<(), Error> {
    db.query(
        "UPDATE contacts SET first_name = $4, last_name = $5, email = $6, phone = $7, emails = $8, phones = $9, type = $10, city = $11,
       company_name = $12, date_of_birth = $13, photo_file_id = $14, address = $15, time_zone = $16, source = $17, dnd = $18, handles = $19
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &params(place, id, t),
    )
    .await?;
    db.query(
        "DELETE FROM contact_values v WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.contact_id = $3
       AND NOT EXISTS (SELECT 1 FROM jsonb_to_recordset($4::jsonb) AS x(kind text, value text) WHERE x.kind = v.kind AND x.value = v.value)",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::json(&values_of(id, t))],
    )
    .await?;
    put_values(db, place, &[(id, t)]).await
}

fn values_of(id: &str, t: &Typed) -> Value {
    let row = |kind: &str, value: &str, confirmed: bool| json!({ "kind": kind, "value": value, "contact_id": id, "confirmed": confirmed });
    let own = |kind: &'static str, list: &[ContactValue]| list.iter().map(|v| row(kind, &v.value, t.confirmed.contains(&v.value))).collect::<Vec<_>>();
    let handles = t.handles.iter().map(|h| row("handle", &handle_key(h), true)).collect();
    Value::Array([own("email", &t.emails), own("phone", &t.phones), handles].concat())
}

pub async fn put_values(db: &Db, place: &Place, contacts: &[(&str, &Typed)]) -> Result<(), Error> {
    let values: Vec<Value> = contacts.iter().flat_map(|(id, t)| values_of(id, t).as_array().cloned().unwrap_or_default()).collect();
    if values.is_empty() {
        return Ok(());
    }
    db.query(
        "INSERT INTO contact_values AS v (sub_account_id, account_id, kind, value, contact_id, confirmed)
     SELECT DISTINCT ON (x.kind, x.value, x.contact_id) $1::uuid, $2::uuid, x.kind, x.value, x.contact_id, x.confirmed
       FROM jsonb_to_recordset($3::jsonb) AS x(kind text, value text, contact_id uuid, confirmed boolean)
     ON CONFLICT (sub_account_id, account_id, kind, value, contact_id) DO UPDATE SET confirmed = excluded.confirmed WHERE v.confirmed <> excluded.confirmed",
        &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(values))],
    )
    .await?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContactState {
    pub typed: Typed,
    pub shared: SharedState,
    pub version: i64,
    pub attached: Option<Value>,
    pub score: Option<Value>,
}

pub fn contact_snapshot(state: &ContactState) -> JsonObject {
    let mut out = match state.typed.to_json() {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    if let Value::Object(shared) = state_of(&state.shared).to_json() {
        out.extend(shared);
    }
    if let Some(attached) = &state.attached {
        out.insert("attached".into(), attached.clone());
    }
    if let Some(score) = &state.score {
        out.insert("engagementScore".into(), score.clone());
    }
    row_snapshot("public.contacts", &out)
}

pub fn log_contact(ctx: &Ctx, id: &str, before: Option<&ContactState>, after: &ContactState) {
    ctx.activity.change(ChangeLine::new(KIND, id, before.map(contact_snapshot), Some(contact_snapshot(after)), before.map(|b| b.version), after.version));
}

pub fn empty_state() -> SharedState {
    SharedState { owner_id: None, follower_ids: Vec::new(), tag_ids: Vec::new(), fields: JsonObject::new(), deleted_at: None }
}

const KEPT: [&str; 10] = ["id", "version", "ownerId", "followerIds", "tags", "fields", "createdAt", "deletedAt", "lastActivityAt", "attribution"];

pub fn hidden_own(hidden: &BTreeSet<String>) -> BTreeSet<String> {
    with_other_forms(hidden.iter()).into_iter().filter(|key| !KEPT.contains(&key.as_str())).collect()
}

pub fn refuse_hidden(input: &Value, hidden: &BTreeSet<String>, path: &str) -> Result<(), ToolError> {
    let unseen = hidden_own(hidden);
    if let Value::Object(map) = input {
        for key in map.keys() {
            if unseen.contains(key) {
                return Err(invalid(format!("{path}{key}"), format!("There is no field \"{key}\".")));
            }
        }
    }
    Ok(())
}

pub fn without_hidden(value: &Value, hidden: &BTreeSet<String>) -> Value {
    let gone = hidden_own(hidden);
    if gone.is_empty() {
        return value.clone();
    }
    match value {
        Value::Object(map) => Value::Object(map.iter().filter(|(key, _)| !gone.contains(*key)).map(|(k, v)| (k.clone(), v.clone())).collect()),
        other => other.clone(),
    }
}

fn some(value: &Option<String>) -> Value {
    value.as_ref().map_or(Value::Null, |v| Value::String(v.clone()))
}

pub fn contact_out(record: &RecordInfo, row: &ContactRow, defs: &[FieldDef], hidden: &BTreeSet<String>, tags: &BTreeMap<String, Value>, columns: &[String]) -> Value {
    let mut fields = values_by_key(defs, &record.fields, hidden);
    if !columns.is_empty() {
        let mut standard = match typed_of(row).to_json() {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        standard.insert("ownerId".into(), some(&record.owner_id));
        standard.insert("followerIds".into(), json!(record.follower_ids));
        standard.insert("createdAt".into(), Value::String(record.created_at.clone()));
        standard.insert("lastActivityAt".into(), some(&row.last_activity_at));
        standard.insert("emailStatus".into(), some(&row.email_status));
        standard.insert("emailCheckedAt".into(), some(&row.email_checked_at));
        let standard = without_hidden(&Value::Object(standard), hidden);
        for column in columns {
            if let Some(value) = standard.get(column) {
                if !fields.contains_key(column) {
                    fields.insert(column.clone(), value.clone());
                }
            }
        }
    }
    let t = &row.typed;
    let mut out = Map::new();
    out.insert("id".into(), Value::String(record.id.clone()));
    out.insert("version".into(), Value::from(record.version));
    out.insert("firstName".into(), some(&t.first_name));
    out.insert("lastName".into(), some(&t.last_name));
    out.insert("email".into(), some(&t.email));
    out.insert("phone".into(), some(&t.phone));
    out.insert("emails".into(), values_json(&t.emails));
    out.insert("phones".into(), values_json(&t.phones));
    out.insert("handles".into(), handles_json(&t.handles));
    out.insert("type".into(), Value::String(t.type_.clone()));
    out.insert("city".into(), some(&t.city));
    out.insert("companyName".into(), some(&t.company_name));
    out.insert("dateOfBirth".into(), some(&t.date_of_birth));
    out.insert("photoFileId".into(), some(&t.photo_file_id));
    out.insert("address".into(), t.address.clone().unwrap_or(Value::Null));
    out.insert("timeZone".into(), some(&t.time_zone));
    out.insert("source".into(), some(&t.source));
    out.insert("dnd".into(), json!(t.dnd));
    out.insert("engagementScore".into(), row.engagement_score.clone());
    out.insert("ownerId".into(), some(&record.owner_id));
    out.insert("followerIds".into(), json!(record.follower_ids));
    out.insert("tags".into(), Value::Array(record.tag_ids.iter().filter_map(|id| tags.get(id).cloned()).collect()));
    out.insert("fields".into(), Value::Object(fields));
    out.insert("createdAt".into(), Value::String(record.created_at.clone()));
    out.insert("deletedAt".into(), some(&record.deleted_at));
    out.insert("lastActivityAt".into(), some(&row.last_activity_at));
    out.insert("attribution".into(), row.attribution.clone());
    out.insert("emailStatus".into(), some(&row.email_status));
    out.insert("emailCheckedAt".into(), some(&row.email_checked_at));
    let unconfirmed = t.unconfirmed();
    if !unconfirmed.is_empty() {
        out.insert("unconfirmed".into(), json!(unconfirmed));
    }
    without_hidden(&Value::Object(out), hidden)
}

pub async fn read_contacts(db: &Db, place: &Place, ids: &[String], visibility: &RecordVisibility, columns: &[String], fields: Option<&[FieldDef]>) -> Result<Vec<Value>, Error> {
    let read = CONTACT_TABLE.read(db, place, ids).await?;
    if read.ids.is_empty() {
        return Ok(Vec::new());
    }
    let defs: Vec<FieldDef> = match fields {
        Some(defs) => defs.iter().filter(|d| d.deleted_at.is_none()).cloned().collect(),
        None => load_fields(db, place, Some(KIND), LoadFields::default()).await?,
    };
    let hidden = hidden_keys(&defs, visibility);
    let mut tag_ids: Vec<String> = Vec::new();
    for record in read.records.values() {
        for id in &record.tag_ids {
            if !tag_ids.contains(id) {
                tag_ids.push(id.clone());
            }
        }
    }
    let tags: BTreeMap<String, Value> = tags_by_ids(db, place, &tag_ids, false).await?.iter().filter(|t| t.deleted_at.is_none()).map(|t| (t.id.clone(), tag_out(t))).collect();
    let mut out = Vec::new();
    for id in &read.ids {
        if let (Some(record), Some(row)) = (read.records.get(id), read.rows.get(id)) {
            if record.kind == KIND {
                out.push(contact_out(record, row, &defs, &hidden, &tags, columns));
            }
        }
    }
    Ok(out)
}

pub async fn read_loaded_contact(db: &Db, place: &Place, loaded: &LoadedRecord<ContactRow>, visibility: &RecordVisibility) -> Result<Value, Error> {
    let defs = load_fields(db, place, Some(KIND), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, visibility);
    let tags: BTreeMap<String, Value> =
        tags_by_ids(db, place, &loaded.record.tag_ids, false).await?.iter().filter(|t| t.deleted_at.is_none()).map(|t| (t.id.clone(), tag_out(t))).collect();
    if loaded.record.kind != KIND {
        return Err(Error::other(format!("the Contact {} has no row", loaded.record.id)));
    }
    Ok(contact_out(&loaded.record, &loaded.row, &defs, &hidden, &tags, &[]))
}

pub async fn read_contact(db: &Db, place: &Place, id: &str, visibility: &RecordVisibility) -> Result<Value, Error> {
    read_contacts(db, place, &[id.to_owned()], visibility, &[], None).await?.into_iter().next().ok_or_else(|| Error::other(format!("the Contact {id} has no row")))
}

pub fn name_of(row: &ContactRow) -> String {
    name_of_typed(&row.typed.to_json())
}

pub fn name_of_typed(t: &Value) -> String {
    contact_display_name(t)
}

pub fn describe_typed(typed: &Typed, hidden: &BTreeSet<String>) -> String {
    let t = without_hidden(&typed.to_json(), hidden);
    let str_of = |key: &str| t.get(key).and_then(Value::as_str);
    let list = |key: &str, show: &dyn Fn(&Value) -> String| -> Option<Vec<String>> { t.get(key).and_then(Value::as_array).filter(|l| !l.is_empty()).map(|l| l.iter().map(show).collect()) };
    let value_of = |v: &Value| v.get("value").and_then(Value::as_str).unwrap_or("").to_owned();
    let handle_of = |v: &Value| format!("{}:{}", v.get("channel").and_then(Value::as_str).unwrap_or(""), v.get("value").and_then(Value::as_str).unwrap_or(""));
    let name = name_of_typed(&json!({ "firstName": str_of("firstName"), "lastName": str_of("lastName"), "email": str_of("email"), "phone": str_of("phone") }));
    let parts = [
        (!name.is_empty()).then_some(name),
        list("emails", &value_of).map(|l| format!("emails {}", l.join(", "))),
        list("phones", &value_of).map(|l| format!("phones {}", l.join(", "))),
        list("handles", &handle_of).map(|l| format!("handles {}", l.join(", "))),
        str_of("type").filter(|v| !v.is_empty()).map(|v| format!("type {v}")),
        str_of("city").filter(|v| !v.is_empty()).map(|v| format!("city {v}")),
        str_of("companyName").filter(|v| !v.is_empty()).map(|v| format!("company {v}")),
        str_of("dateOfBirth").filter(|v| !v.is_empty()).map(|v| format!("born {v}")),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join("; ")
}

fn is_snapshot(value: &Value) -> bool {
    value.is_object() && matches!(value.get("firstName"), Some(Value::String(_) | Value::Null)) && value.get("emails").is_some_and(Value::is_array)
}

fn in_trash(state: &Value) -> bool {
    state.is_object() && state.get("deletedAt").is_some_and(|d| !d.is_null())
}

pub const VALUES_HOOK: &str = "contact-values";

pub async fn lock_undo_values(db: &Db, place: &Place, lines: &[UndoLine]) -> Result<(), Error> {
    let ours: Vec<&UndoLine> = lines.iter().filter(|l| l.record_kind == KIND && l.before.is_object() && !in_trash(&l.before)).collect();
    if ours.is_empty() {
        return Ok(());
    }
    if load_settings(db, place, false).await?.duplicates != "allowed" {
        lock_undo_contact_values(db, place, &ours).await?;
    }
    if ours.iter().any(|line| line.after.is_null() || in_trash(&line.after)) {
        lock_room(db, &place.sub_account_id, RoomKind::Contact).await?;
    }
    Ok(())
}

async fn lock_undo_contact_values(db: &Db, place: &Place, ours: &[&UndoLine]) -> Result<(), Error> {
    let mut values: Vec<(ValueKind, String)> = Vec::new();
    let mut add = |emails: &[ContactValue], phones: &[ContactValue]| {
        values.extend(emails.iter().map(|v| (ValueKind::Email, v.value.clone())));
        values.extend(phones.iter().map(|v| (ValueKind::Phone, v.value.clone())));
    };
    for l in ours {
        if is_snapshot(&l.before) {
            add(&values_from(&l.before["emails"]), &values_from(l.before.get("phones").unwrap_or(&Value::Null)));
        }
    }
    let mut now: Vec<String> = Vec::new();
    for l in ours {
        if !is_snapshot(&l.before) && in_trash(&l.after) && !now.contains(&l.record_id) {
            now.push(l.record_id.clone());
        }
    }
    for row in load_rows(db, place, &now, false).await?.values() {
        add(&row.typed.emails, &row.typed.phones);
    }
    lock_values(db, place, &values).await
}

pub fn typed_from_snapshot(state: &Value) -> Typed {
    let get = |key: &str| state.get(key).cloned().unwrap_or(Value::Null);
    let mut typed = Typed {
        first_name: snapshot_text(state, "firstName"),
        last_name: snapshot_text(state, "lastName"),
        email: snapshot_text(state, "email"),
        phone: snapshot_text(state, "phone"),
        emails: values_from(&get("emails")),
        phones: values_from(&get("phones")),
        handles: handles_from(&get("handles")),
        type_: snapshot_text(state, "type").unwrap_or_default(),
        city: snapshot_text(state, "city"),
        company_name: snapshot_text(state, "companyName"),
        date_of_birth: snapshot_text(state, "dateOfBirth"),
        photo_file_id: snapshot_text(state, "photoFileId"),
        address: Some(get("address")).filter(|a| !a.is_null()),
        time_zone: snapshot_text(state, "timeZone"),
        source: snapshot_text(state, "source"),
        dnd: strings(&get("dnd")).unwrap_or_default(),
        confirmed: Vec::new(),
    };
    let waiting = strings(&get("unconfirmed")).unwrap_or_default();
    typed.confirmed = typed.addresses().filter(|a| !waiting.contains(a)).cloned().collect();
    typed
}

async fn put_shared(db: &Db, place: &Place, record: &RecordInfo, next: SharedState) -> Result<i64, Error> {
    let defs = load_fields(db, place, Some(KIND), LoadFields::default()).await?;
    let defs_of = defs_of(&defs);
    let lines = save_states(db, place, &[StateChange { record: record.clone(), next }], &defs_of, SaveOptions { owners: Some(false), ..SaveOptions::default() }).await?;
    if let Some(line) = lines.first() {
        return Ok(line.version_after);
    }
    Ok(bump_versions(db, place, std::slice::from_ref(&record.id)).await?.get(&record.id).copied().unwrap_or(record.version + 1))
}

struct RestoredContact {
    version: i64,
    score: Option<(i64, i64)>,
}

async fn restore_one(db: &Db, place: &Place, record: &RecordInfo, state: &Value, was: Option<&Value>) -> Result<RestoredContact, Error> {
    if state.is_null() {
        let mut next = state_of(&record.shared());
        next.deleted_at = Some(match &record.deleted_at {
            Some(at) => at.clone(),
            None => iso_ms(database_now(db).await?),
        });
        return Ok(RestoredContact { version: put_shared(db, place, record, next).await?, score: None });
    }
    if !is_snapshot(state) {
        return Err(Error::other(format!("a contact line of {} holds no Contact", record.id)));
    }
    let mut typed = typed_from_snapshot(state);
    if state.get("unconfirmed").is_none() {
        let waiting = unconfirmed_addresses(db, place, &record.id).await?;
        typed.confirmed.retain(|a| !waiting.contains(a));
    }
    write_typed(db, place, &record.id, &typed).await?;
    if let Some(attached) = state.get("attached").filter(|a| !a.is_null()) {
        let attached: Attachments = serde_json::from_value(attached.clone()).map_err(|e| Error::other(e.to_string()))?;
        set_attachments(db, place, &record.id, &attached).await?;
    }
    let mut score = None;
    if score_in(state).is_some() && load_rows(db, place, std::slice::from_ref(&record.id), false).await?.get(&record.id).is_some_and(|r| r.erased_at.is_none()) {
        let back = take_back(db, place, &record.id, state, was.unwrap_or(&Value::Null)).await?;
        score = Some(match back {
            Some(back) => (back.from.score, back.to.score),
            None => {
                let now = read_score(db, place, &record.id).await?;
                (now, now)
            }
        });
    }
    let shared = SharedState {
        owner_id: match state.get("ownerId") {
            None => record.owner_id.clone(),
            Some(owner) => owner.as_str().map(str::to_owned),
        },
        follower_ids: state.get("followerIds").and_then(strings).unwrap_or_else(|| record.follower_ids.clone()),
        tag_ids: state.get("tagIds").and_then(strings).unwrap_or_else(|| record.tag_ids.clone()),
        fields: state.get("fields").and_then(Value::as_object).cloned().unwrap_or_else(|| record.fields.clone()),
        deleted_at: state.get("deletedAt").and_then(Value::as_str).map(str::to_owned),
    };
    let version = put_shared(db, place, record, shared).await?;
    Ok(RestoredContact { version, score })
}

fn put_of(restored: &RestoredContact, state: &Value, was: Option<&Value>) -> Option<Put> {
    let (from, to) = restored.score?;
    let (Value::Object(state), Some(Value::Object(was))) = (state, was) else { return None };
    let mut before = was.clone();
    before.extend(score_snapshot(from));
    let mut after = state.clone();
    after.extend(score_snapshot(to));
    Some(Put { before: Some(before), after: Some(after) })
}

struct Merged {
    kept_id: String,
    id: String,
    undone: bool,
}

fn merged_in(items: &[UndoItem]) -> Vec<Merged> {
    let kept: Vec<&UndoItem> = items.iter().filter(|i| is_snapshot(&i.state) && score_in(&i.state).is_some()).collect();
    let merged: Vec<&UndoItem> = items
        .iter()
        .filter(|i| is_snapshot(&i.state) && i.state.get("attached").is_some() && score_in(&i.state).is_none() && in_trash(&i.state) != i.was.as_ref().is_some_and(in_trash))
        .collect();
    let [kept] = kept[..] else { return Vec::new() };
    merged.into_iter().filter(|m| m.record_id != kept.record_id).map(|m| Merged { kept_id: kept.record_id.clone(), id: m.record_id.clone(), undone: !in_trash(&m.state) }).collect()
}

fn values_in(state: &Value) -> BTreeSet<String> {
    if !is_snapshot(state) {
        return BTreeSet::new();
    }
    let emails = values_from(&state["emails"]);
    let phones = values_from(state.get("phones").unwrap_or(&Value::Null));
    emails.iter().map(|v| format!("email:{}", v.value)).chain(phones.iter().map(|v| format!("phone:{}", v.value))).collect()
}

pub struct ContactUndo;

#[async_trait]
impl RecordUndoTarget for ContactUndo {
    fn includes(&self) -> Vec<String> {
        vec![PLAN_ROOM_CHECK.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, place, &[record_id.to_owned()]).await?.get(record_id).copied())
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let found = find_records(db, place, &[record_id.to_owned()], true).await?;
        let Some(record) = found.get(record_id) else { return Err(Error::other(format!("the Contact {record_id} is gone"))) };
        let restored = restore_one(db, place, record, state, was).await?;
        Ok(Restored { version: restored.version, also_changed: None, put: put_of(&restored, state, was) })
    }

    fn can_lock_many(&self) -> bool {
        true
    }

    fn can_restore_many(&self) -> bool {
        true
    }

    async fn lock_versions(&self, db: &Db, place: &Place, record_ids: &[String]) -> Result<Option<IndexMap<String, i64>>, Error> {
        Ok(Some(lock_records(db, place, record_ids).await?))
    }

    async fn restore_many(&self, db: &Db, place: &Place, items: &[UndoItem]) -> Result<Option<IndexMap<String, RestoredMany>>, Error> {
        let ids: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
        let found = find_records(db, place, &ids, true).await?;
        let mut out: IndexMap<String, RestoredMany> = IndexMap::new();
        let made: Vec<&RecordInfo> = items.iter().filter(|i| i.state.is_null()).filter_map(|i| found.get(&i.record_id)).collect();
        if !made.is_empty() {
            let defs = load_fields(db, place, Some(KIND), LoadFields::default()).await?;
            let now = iso_ms(database_now(db).await?);
            let changes: Vec<StateChange> = made
                .iter()
                .map(|record| {
                    let mut next = state_of(&record.shared());
                    next.deleted_at = Some(record.deleted_at.clone().unwrap_or_else(|| now.clone()));
                    StateChange { record: (*record).clone(), next }
                })
                .collect();
            let defs_of = defs_of(&defs);
            let lines = save_states(db, place, &changes, &defs_of, SaveOptions { owners: Some(false), ..SaveOptions::default() }).await?;
            for line in lines {
                out.insert(line.record_id.clone(), RestoredMany { version: line.version_after, put: None });
            }
            let unchanged: Vec<String> = made.iter().filter(|r| !out.contains_key(&r.id)).map(|r| r.id.clone()).collect();
            for (id, version) in bump_versions(db, place, &unchanged).await? {
                out.insert(id, RestoredMany { version, put: None });
            }
        }
        for item in items {
            if item.state.is_null() {
                continue;
            }
            let Some(record) = found.get(&item.record_id) else { return Err(Error::other(format!("the Contact {} is gone", item.record_id))) };
            let restored = restore_one(db, place, record, &item.state, item.was.as_ref()).await?;
            let put = put_of(&restored, &item.state, Some(item.was.as_ref().unwrap_or(&Value::Null)));
            out.insert(item.record_id.clone(), RestoredMany { version: restored.version, put });
        }
        for merged in merged_in(items) {
            let live = load_rows(db, place, &[merged.kept_id.clone(), merged.id.clone()], false).await?;
            if [&merged.kept_id, &merged.id].iter().all(|id| live.get(*id).is_some_and(|r| r.erased_at.is_none())) {
                if merged.undone {
                    move_score_events_back(db, place, &merged.kept_id, &merged.id).await?;
                } else {
                    move_score_events(db, place, &merged.id, &merged.kept_id).await?;
                }
            }
        }
        Ok(Some(out))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = ctx.db()?;
        let ids: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
        let check_duplicates = load_settings(db, place, false).await?.duplicates != "allowed";
        let was_gone = |was: Option<&Value>| was.is_some_and(|w| w.is_null() || in_trash(w));
        if !check_duplicates && !items.iter().any(|item| was_gone(item.was.as_ref())) {
            return Ok(());
        }
        let records = find_records(db, place, &ids, false).await?;
        let mut added = 0i64;
        for item in items {
            if let Some(record) = records.get(&item.record_id) {
                added += i64::from(record.deleted_at.is_none()) - i64::from(!was_gone(item.was.as_ref()));
            }
        }
        if added > 0 {
            let room = plan_room(ctx, RoomKind::Contact, Some(&place.sub_account_id)).await?;
            if room.over_limit {
                return Err(invalid("entryId", format!("{} Nothing was undone.", room.message)).into());
            }
        }
        if !check_duplicates {
            return Ok(());
        }
        let contact_rows = load_rows(db, place, &ids, false).await?;
        let mut fresh: Vec<(String, ValueKind, String)> = Vec::new();
        for item in items {
            let (Some(record), Some(row)) = (records.get(&item.record_id), contact_rows.get(&item.record_id)) else { continue };
            if record.deleted_at.is_some() || row.erased_at.is_some() {
                continue;
            }
            let was = item.was.as_ref();
            let was_live = was.is_some_and(|w| w.is_object() && w.get("deletedAt").is_none_or(Value::is_null));
            let before = if was_live {
                let w = was.unwrap_or(&Value::Null);
                if is_snapshot(w) { Some(values_in(w)) } else { None }
            } else {
                Some(BTreeSet::new())
            };
            let Some(before) = before else { continue };
            for v in &row.typed.emails {
                if !before.contains(&format!("email:{}", v.value)) {
                    fresh.push((row.id.clone(), ValueKind::Email, v.value.clone()));
                }
            }
            for v in &row.typed.phones {
                if !before.contains(&format!("phone:{}", v.value)) {
                    fresh.push((row.id.clone(), ValueKind::Phone, v.value.clone()));
                }
            }
        }
        if fresh.is_empty() {
            return Ok(());
        }
        let pairs: Vec<(ValueKind, String)> = fresh.iter().map(|(_, kind, value)| (*kind, value.clone())).collect();
        lock_values(db, place, &pairs).await?;
        let asked: Vec<(&str, String)> = fresh.iter().map(|(_, kind, value)| (kind.as_str(), value.clone())).collect();
        let held = holders(db, place, &asked, &[], false).await?;
        for (id, kind, value) in &fresh {
            let other = held.get(&format!("{}:{}", kind.as_str(), value)).and_then(|ids| ids.iter().find(|h| *h != id));
            if let Some(other) = other {
                let name = contact_rows.get(id).map_or_else(|| "A Contact".to_owned(), name_of);
                let message = held_message(ctx, db, place, *kind, value, other).await?;
                return Err(invalid("entryId", format!("{name} cannot get the {} {value} back: {message} Merge the two instead.", kind.as_str())).into());
            }
        }
        Ok(())
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let rows = load_rows(db, place, &[record_id.to_owned()], false).await?;
        Ok(Some(match rows.get(record_id) {
            Some(row) => {
                let defs = load_fields(db, place, Some(KIND), LoadFields::default()).await?;
                format!("it is now {}", describe_typed(&typed_of(row), &hidden_keys(&defs, visibility)))
            }
            None => "it is gone".to_owned(),
        }))
    }
}

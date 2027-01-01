// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NestedCallOptions};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::json::{JsonObject, same_value};
use madops_base::kit::uuidv7;
use madops_base::record::{
    FieldDef, LoadFields, LoadedRecord, Place, RecordInfo, RoomKind, SaveOptions, SharedState, StateChange, TagRow, VisibleOptions, apply_values, bump_versions, check_required,
    default_owner, fills_in, hidden_keys, invalid, load_fields, not_found, place_of, record_follow_ons, record_lines, require_plan_room, save_states, state_of, tag_names,
};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::BoxFuture;
use serde_json::{Map, Value, json};

use madops_base::record::attachments::Attachments;
use madops_base::record::{ensure_tags, find_records};
use crate::rules::{Settings, Valued, refuse_duplicates};
use crate::store::{CONTACT_TABLE, ContactHandle, ContactRow, ContactState, KIND, Typed, empty_state, insert_contact, load_rows, log_contact, typed_of, without_hidden, write_typed};
use crate::values::{self, ContactValue, ValueKind, checked_address, checked_date, checked_list, checked_time_zone, checked_value, primary_of};

pub fn log_new_tag(ctx: &Ctx, tag: &TagRow) {
    let after = json!({ "id": tag.id, "name": tag.name, "color": tag.color, "category": tag.category, "deletedAt": tag.deleted_at });
    ctx.activity.change(ChangeLine::new("tag", &tag.id, None, after.as_object().cloned(), None, tag.version));
}

pub async fn visible_contact(ctx: &Ctx, place: &Place, id: &str, lock: bool, trash: bool) -> Result<LoadedRecord<ContactRow>, Error> {
    let found = CONTACT_TABLE.visible(ctx, place, id, KIND, VisibleOptions { lock, trash }).await?;
    if found.row.erased_at.is_some() {
        return Err(not_found().into());
    }
    Ok(found)
}

pub async fn matched_contact(ctx: &Ctx, place: &Place, id: &str) -> Result<LoadedRecord<ContactRow>, Error> {
    let db = ctx.db()?;
    let found = find_records(db, place, &[id.to_owned()], true).await?;
    let Some(record) = found.get(id).filter(|r| r.deleted_at.is_none() && r.kind == KIND) else { return Err(not_found().into()) };
    let rows = load_rows(db, place, &[id.to_owned()], true).await?;
    let Some(row) = rows.get(id).filter(|r| r.erased_at.is_none()) else { return Err(not_found().into()) };
    Ok(LoadedRecord { record: record.clone(), row: row.clone() })
}

pub fn attached_json(attached: &Attachments) -> Value {
    serde_json::to_value(attached).unwrap_or(Value::Null)
}

pub const CONTACT_CREATE_TABLES: [&str; 7] = ["records", "contacts", "contact_values", "record_state", "record_tags", "tags", "custom_field_index"];

fn addresses(input: &Value, kind: ValueKind, path: &str, country: Option<&str>) -> Result<Vec<ContactValue>, ToolError> {
    let name = kind.as_str();
    let single = input.get(name);
    if let Some(list) = input.get(&format!("{name}s")) {
        if single.is_some() {
            return Err(invalid(format!("{path}{name}"), format!("Give {name} or {name}s, not both.")));
        }
        let items = list.as_array().cloned().unwrap_or_default();
        return checked_list(kind, &items, &[], &format!("{path}{name}s"), country);
    }
    Ok(match values::text(single) {
        None => Vec::new(),
        Some(value) => vec![ContactValue { value: checked_value(kind, &value, &format!("{path}{name}"), country)?, label: None, primary: true }],
    })
}

pub fn new_typed(input: &Value, path: &str, country: Option<&str>) -> Result<Typed, ToolError> {
    let emails = addresses(input, ValueKind::Email, path, country)?;
    let phones = addresses(input, ValueKind::Phone, path, country)?;
    new_typed_with_values(input, emails, phones, path)
}

pub fn new_typed_with_values(input: &Value, emails: Vec<ContactValue>, phones: Vec<ContactValue>, path: &str) -> Result<Typed, ToolError> {
    let at = |field: &str| format!("{path}{field}");
    let first_name = js::trim(input.get("firstName").and_then(Value::as_str).unwrap_or("")).to_owned();
    let handle = input.get("handle").filter(|h| h.is_object());
    if first_name.is_empty() && values::text(input.get("lastName")).is_none() && emails.is_empty() && phones.is_empty() && handle.is_none() {
        let message = "A Contact needs a name, an email or a phone.";
        return Err(ToolError::new(ErrorCode::InvalidInput, message).with_fields(vec![
            FieldProblem::new(at("firstName"), message),
            FieldProblem::new(at("email"), message),
            FieldProblem::new(at("phone"), message),
        ]));
    }
    let dob = values::text(input.get("dateOfBirth"));
    let zone = values::text(input.get("timeZone"));
    let email = primary_of(&emails);
    let phone = primary_of(&phones);
    let date_of_birth = match dob {
        None => None,
        Some(dob) => Some(checked_date(&dob, &at("dateOfBirth"))?),
    };
    let address = match input.get("address") {
        None => None,
        Some(address) => Some(checked_address(address, &at("address"))?),
    };
    let time_zone = match zone {
        None => None,
        Some(zone) => Some(checked_time_zone(&zone, &at("timeZone"))?),
    };
    let mut dnd: Vec<String> = Vec::new();
    for channel in input.get("dnd").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if !dnd.iter().any(|d| d == channel) {
            dnd.push(channel.to_owned());
        }
    }
    Ok(Typed {
        confirmed: emails.iter().chain(&phones).map(|v| v.value.clone()).collect(),
        first_name: (!first_name.is_empty()).then_some(first_name),
        last_name: values::text(input.get("lastName")),
        email,
        phone,
        emails,
        phones,
        handles: handle.map(ContactHandle::given).into_iter().collect(),
        type_: input.get("type").and_then(Value::as_str).unwrap_or("lead").to_owned(),
        city: values::text(input.get("city")),
        company_name: values::text(input.get("companyName")),
        date_of_birth,
        photo_file_id: None,
        address,
        time_zone,
        source: values::text(input.get("source")),
        dnd,
    })
}

pub fn values_of(emails: &[ContactValue], phones: &[ContactValue], paths: &(dyn Fn(ValueKind, usize) -> String + Sync)) -> Vec<Valued> {
    let mut out: Vec<Valued> = emails.iter().enumerate().map(|(i, v)| Valued { kind: ValueKind::Email, value: v.value.clone(), path: paths(ValueKind::Email, i) }).collect();
    out.extend(phones.iter().enumerate().map(|(i, v)| Valued { kind: ValueKind::Phone, value: v.value.clone(), path: paths(ValueKind::Phone, i) }));
    out
}

#[derive(Clone, Debug, Default)]
pub struct Extras {
    pub owner_id: Option<String>,
    pub tags: Option<Vec<String>>,
    pub fields: Option<JsonObject>,
    pub attribution: Option<Value>,
    pub from_team: bool,
}

pub async fn replayed_contact(ctx: Ctx, saved: Value) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let id = saved.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    visible_contact(&ctx, &place, &id, false, true).await?;
    let (_, hidden) = fields_for(&ctx, ctx.db()?, &place).await?;
    let mut out = match without_hidden(&saved, &hidden) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let fields: Map<String, Value> = saved.get("fields").and_then(Value::as_object).map_or_else(Map::new, |f| f.iter().filter(|(key, _)| !hidden.contains(*key)).map(|(k, v)| (k.clone(), v.clone())).collect());
    out.insert("fields".into(), Value::Object(fields));
    Ok(Value::Object(out))
}

pub async fn fields_for(ctx: &Ctx, db: &Db, place: &Place) -> Result<(Vec<FieldDef>, BTreeSet<String>), Error> {
    let defs = load_fields(db, place, Some(KIND), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    Ok((defs, hidden))
}

pub const LINK_BATCH: usize = 1000;

pub async fn link_to_companies(ctx: &Ctx, contact_ids: &[String], key: &str) -> Result<(), Error> {
    if contact_ids.is_empty() {
        return Ok(());
    }
    let pass = |code: ErrorCode| matches!(code, ErrorCode::InvalidInput | ErrorCode::Forbidden | ErrorCode::NotFound);
    let setting = match ctx.tools().call("companies.settings.get", json!({})).await?.into_result() {
        Ok(data) => data,
        Err(error) if pass(error.code) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if setting.get("autoLink") != Some(&Value::Bool(true)) {
        return Ok(());
    }
    let mut start = 0;
    while start < contact_ids.len() {
        let end = (start + LINK_BATCH).min(contact_ids.len());
        let mut input = Map::new();
        input.insert("contactIds".into(), json!(contact_ids[start..end]));
        if start == 0 && contact_ids.len() > LINK_BATCH {
            input.insert("later".into(), json!(contact_ids[LINK_BATCH..]));
        }
        let linked = ctx
            .tools()
            .call_with("companies.contacts.link", Value::Object(input), NestedCallOptions { key: Some(format!("auto-link:{key}:{start}")), ..Default::default() })
            .await?
            .into_result();
        if let Err(error) = linked {
            if !pass(error.code) {
                return Err(error.into());
            }
        }
        start += LINK_BATCH;
    }
    Ok(())
}

pub fn defs_of(defs: &[FieldDef]) -> impl Fn(String) -> BoxFuture<Result<Vec<FieldDef>, Error>> + Send + Sync + use<> {
    let defs = defs.to_vec();
    move |_: String| {
        let defs = defs.clone();
        Box::pin(async move { Ok(defs) }) as BoxFuture<Result<Vec<FieldDef>, Error>>
    }
}

fn sorted_unique(ids: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out.sort_by(|a, b| js::cmp16(a, b));
    out
}

pub const ARRIVED_BY_AD: &str = "contacts.arrived-by-ad";

pub fn came_from(by: PrincipalKind, given: Option<&Value>) -> Value {
    let get = |key: &str| given.and_then(|g| g.get(key)).cloned().unwrap_or(Value::Null);
    let via = match get("via") {
        Value::Null => match by {
            PrincipalKind::User | PrincipalKind::InAppAssistant => json!("manual"),
            PrincipalKind::App | PrincipalKind::ConnectedAssistant => json!("api"),
            _ => Value::Null,
        },
        via => via,
    };
    if via.is_null() && given.is_none() {
        return Value::Null;
    }
    let keys = ["source", "medium", "campaign", "term", "content", "page", "referrer", "clickId", "clickKind", "adId", "throughId"];
    keys.iter().map(|key| ((*key).to_owned(), get(key))).chain([("via".to_owned(), via)]).collect::<Map<_, _>>().into()
}

pub async fn add_contact(ctx: &Ctx, db: &Db, place: &Place, typed: &Typed, extras: Extras, path: &str) -> Result<String, Error> {
    let kind = ctx.tenant.principal.kind;
    if kind != PrincipalKind::Visitor && kind != PrincipalKind::Provider {
        require_plan_room(ctx, RoomKind::Contact, &format!("{path}firstName")).await?;
    }
    let (defs, hidden) = fields_for(ctx, db, place).await?;
    let fields = apply_values(&defs, &JsonObject::new(), &extras.fields.unwrap_or_default(), &hidden, &format!("{path}fields"))?;
    if fills_in(ctx) {
        check_required(&defs, &fields, &format!("{path}fields"), None)?;
    }
    let names = tag_names(&extras.tags.unwrap_or_default(), &format!("{path}tags"))?;
    let id = uuidv7();
    let from = came_from(kind, extras.attribution.as_ref());
    let record = insert_contact(db, place, &id, typed, &from).await?;
    let mut version = record.version;
    let mut shared = empty_state();
    shared.owner_id = extras.owner_id.or_else(|| default_owner(ctx));
    shared.fields = fields;
    if shared.owner_id.is_some() || !names.is_empty() || !shared.fields.is_empty() {
        let tags = ensure_tags(db, place, &names, &mut |tag| log_new_tag(ctx, tag)).await?;
        shared.tag_ids = sorted_unique(tags.iter().map(|t| t.id.clone()).collect());
        let lines = save_states(db, place, &[StateChange { record: record.clone(), next: shared.clone() }], &defs_of(&defs), SaveOptions::default()).await?;
        if let Some(line) = lines.iter().find(|l| l.record_id == id) {
            version = line.version_after;
        }
        record_follow_ons(ctx, &lines, std::slice::from_ref(&id), None);
    }
    log_contact(ctx, &id, None, &ContactState { typed: typed.clone(), shared, version, attached: None, score: None });
    if extras.from_team {
        return Ok(id);
    }
    let mut event = BusinessEventInput::new("contacts.created", json!({ "contactId": id, "source": typed.source }).as_object().cloned().unwrap_or_default());
    if typed.handles.iter().any(|h| h.channel == "sms") {
        event.data.insert("notice".into(), json!(true));
    }
    event.record_kind = Some(KIND.to_owned());
    event.record_id = Some(id.clone());
    ctx.activity.event(event);
    if ["clickId", "adId"].iter().any(|key| !from.get(*key).is_none_or(Value::is_null)) {
        let mut event = BusinessEventInput::new(ARRIVED_BY_AD, json!({ "contactId": id }).as_object().cloned().unwrap_or_default());
        event.record_kind = Some(KIND.to_owned());
        event.record_id = Some(id.clone());
        ctx.activity.event(event);
    }
    Ok(id)
}

pub async fn save_contact(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    current: &LoadedRecord<ContactRow>,
    typed: &Typed,
    shared: &SharedState,
    defs: &[FieldDef],
    attached: Option<(&Attachments, &Attachments)>,
) -> Result<Option<i64>, Error> {
    let record: &RecordInfo = &current.record;
    let before = typed_of(&current.row);
    let typed_changed = !same_value(&before.to_json(), &typed.to_json()) || attached.is_some();
    let lines = save_states(db, place, &[StateChange { record: record.clone(), next: shared.clone() }], &defs_of(defs), SaveOptions::default()).await?;
    if !typed_changed && lines.is_empty() {
        return Ok(None);
    }
    let version = match lines.iter().find(|l| l.record_id == record.id) {
        Some(line) => line.version_after,
        None => bump_versions(db, place, std::slice::from_ref(&record.id)).await?.get(&record.id).copied().unwrap_or(record.version + 1),
    };
    if typed_changed {
        write_typed(db, place, &record.id, typed).await?;
        record_follow_ons(ctx, &lines, std::slice::from_ref(&record.id), None);
        log_contact(
            ctx,
            &record.id,
            Some(&ContactState { typed: before, shared: state_of(&record.shared()), version: record.version, attached: attached.map(|(b, _)| attached_json(b)), score: None }),
            &ContactState { typed: typed.clone(), shared: shared.clone(), version, attached: attached.map(|(_, a)| attached_json(a)), score: None },
        );
    } else {
        record_lines(ctx, &lines, None);
    }
    Ok(Some(version))
}

pub async fn check_new_values(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    before: (&[ContactValue], &[ContactValue]),
    after: &Typed,
    paths: &(dyn Fn(ValueKind, usize) -> String + Sync),
    own: &[String],
    settings: Option<&Settings>,
) -> Result<(), Error> {
    let mut known: BTreeSet<String> = before.0.iter().map(|v| format!("email:{}", v.value)).collect();
    known.extend(before.1.iter().map(|v| format!("phone:{}", v.value)));
    let fresh: Vec<Valued> = values_of(&after.emails, &after.phones, paths).into_iter().filter(|v| !known.contains(&format!("{}:{}", v.kind.as_str(), v.value))).collect();
    refuse_duplicates(ctx, db, place, &fresh, own, settings).await
}

pub fn refuse_no_value(t: &Typed, path: &str) -> Result<(), ToolError> {
    let blank = |v: &Option<String>| js::trim(v.as_deref().unwrap_or("")).is_empty();
    if blank(&t.first_name) && blank(&t.last_name) && t.emails.is_empty() && t.phones.is_empty() && t.handles.is_empty() {
        let message = "A Contact needs a name, an email or a phone; keep at least one.";
        return Err(ToolError::new(ErrorCode::InvalidInput, message).with_fields(vec![FieldProblem::new(format!("{path}email"), message), FieldProblem::new(format!("{path}phone"), message)]));
    }
    Ok(())
}

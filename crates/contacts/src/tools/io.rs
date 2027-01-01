// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NestedCallOptions};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::js::{js_keys, node_base64};
use madops_base::json::{JsonObject, canonical_json, iso_ms, stringify, stringify_pretty};
use madops_base::kit::uuidv7;
use madops_base::record::asked::{asked_selection, keep_asked_selection};
use madops_base::record::attachments::{AttachmentsOptions, CreatedBy, FileOwner, OwnedFile, add_owned_file, attachments_of};
use madops_base::record::cells::{CellReader, DATE_ORDER};
use madops_base::record::tags::{listed_tags, uncut_tags};
use madops_base::record::exports::{ExportFound, ExportHolds, FindExport, HeldKeys, MadeBy, export_owner, needs_export_approval};
use madops_base::record::imports::{
    AddedRecord, ColumnTargets, IMPORT_LINE_VERSION, IMPORT_UNDONE_SQL, RejectedFile, RejectedRow, column_index, import_batches, import_file_owner, import_line_target, mapped_columns, no_rows_in,
    RowCells, row_cells, row_reason, set_added_state,
};
use madops_base::record::{
    EXAMPLE_ID, ExportCsv, FILTER, ID, ListFields, NamedContact, PLAN_ROOM_CHECK, Place, UNDO_TOOL, QueryOptions, RecordUndoTarget, Restored, RoomKind, Selection, UndoItem, acting_user, apply_values, can_see, check_fields, check_operators,
    check_required, db_of, default_owner, ensure_tags, export_csv, find_records, forbidden, hidden_files, heard_names, hidden_keys, input_key, invalid, json_param, list_filter_env, load_fields, may_do, not_found, one, phone_country,
    place_country, place_of, place_today, plan_room, query_records, read_cursor, record_tool, refresh_statistics, remember_name, row_iso, rows, state_of, tag_names, text, unseen_ids, write_cursor,
};
use madops_base::shared::js;
use madops_base::shared::person_name::{self, another_name, folded, one_line, person_named, split_listed_name, split_name};
use madops_base::shared::phone::phone_and_kind;
use madops_base::shared::postal_address::country_code;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, Permission, RoleAction, SensitiveKind, Sensitivity, Spends, Tool, ToolNeed, UndoRule, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::contact::{came_from, fields_for, link_to_companies, log_new_tag, new_typed_with_values, save_contact, visible_contact};
use crate::deps::Deps;
use crate::rules::{holders, load_settings, lock_all_values};
use crate::schemas::{export_job, import_job, import_listed, postal_address};
use crate::store::{ContactState, KIND, Typed, empty_state, hidden_own, insert_contact, load_rows, log_contact, name_of_typed, put_values, read_contacts, strings, typed_of, without_hidden};
use crate::tools::import_cells::{contact_type, type_reading};
use crate::tools::opt_outs::{LeftOut, OptOutColumn, TARGETS, left_out, opt_out_column};
use crate::tools::privacy::next_dnd;
use crate::tools::verify::{CHECK_SETTINGS_TOOL, NOT_AVAILABLE, NOT_AVAILABLE_NEXT, email_verification, import_verify_estimate, plan_import_verify, verification_out};
use crate::values::{self, ContactValue, ValueKind, checked_address, checked_time_zone, checked_value, primary_of, values_from, with_added};

const IMPORT_BATCH: i64 = 10_000;
const LARGE_IMPORT: usize = 10_000;

const IMPORT_SOURCE: &str = "Import";

const EXPORT_FIELDS: [&str; 14] = ["firstName", "lastName", "email", "phone", "type", "city", "companyName", "dateOfBirth", "source", "timeZone", "tags", "ownerId", "createdAt", "engagementScore"];

const TEXT_LIMIT: usize = 200;
const LABEL_LIMIT: usize = 100;

const IMPORT_TARGETS: [&str; 22] = [
    "fullName",
    "firstName",
    "lastName",
    "email",
    "phone",
    "type",
    "city",
    "companyName",
    "dateOfBirth",
    "source",
    "timeZone",
    "otherPhone",
    "phoneLabel",
    "otherPhoneLabel",
    "address.street",
    "address.postalCode",
    "address.region",
    "address.country",
    "tags",
    "visits.left",
    "visits.pack",
    "visits.until",
];

const OPT_OUTS_IMPORT: &str = "consent.opt-outs.import";
const ADD_VISITS: &str = "memberships.visits.import";
const CHECK_VISITS: &str = "memberships.visits.import-check";

fn import_only(target: &str) -> Option<&'static str> {
    Some(match target {
        "otherPhone" | "phoneLabel" | "otherPhoneLabel" => "phone",
        "address.street" | "address.postalCode" | "address.region" | "address.country" => "address",
        "tags" => "tags",
        _ => return None,
    })
}

fn field_word(key: &str) -> &'static str {
    match key {
        "firstName" => "First name",
        "lastName" => "Last name",
        "email" => "Email",
        "phone" => "Phone",
        "type" => "Type",
        "city" => "City",
        "companyName" => "Company name",
        "dateOfBirth" => "Date of birth",
        "source" => "Source",
        "timeZone" => "Time zone",
        "otherPhone" => "Second phone",
        "phoneLabel" => "Phone type",
        "otherPhoneLabel" => "Second phone type",
        "address.street" => "Street address",
        "address.postalCode" => "Postal code",
        "address.region" => "State or region",
        "address.country" => "Country",
        "tags" => "Tags",
        "visits.left" => "Visits left",
        "visits.until" => "Last day of the visits",
        "address" => "Address",
        _ => "",
    }
}

#[derive(Clone, Debug)]
struct Outcome {
    row: i64,
    outcome: &'static str,
    contact_id: Option<String>,
    reason: Option<String>,
    warnings: Option<Vec<String>>,
    named: Vec<Value>,
    who: Option<String>,
}

impl Outcome {
    fn to_json(&self, all_warnings: bool) -> Value {
        let mut out = Map::new();
        out.insert("row".into(), json!(self.row));
        out.insert("outcome".into(), json!(self.outcome));
        out.insert("contactId".into(), json!(self.contact_id));
        out.insert("reason".into(), json!(self.reason));
        if let Some(warnings) = &self.warnings
            && (all_warnings || !warnings.is_empty())
        {
            out.insert("warnings".into(), json!(warnings));
        }
        if !self.named.is_empty() {
            out.insert("named".into(), json!(self.named));
        }
        if let Some(who) = &self.who {
            out.insert("name".into(), json!(who));
        }
        Value::Object(out)
    }
}

fn name_later(named: &mut Vec<Value>, id: &str, added_row: &HashMap<String, i64>) -> String {
    named.push(json!({ "id": id, "row": added_row.get(id) }));
    format!("{{{}}}", named.len() - 1)
}

fn with_names(said: &str, named: &[Value], unseen: &HashSet<String>, name_of: &dyn Fn(&str) -> Option<String>) -> String {
    named.iter().enumerate().fold(said.to_owned(), |said, (i, contact)| {
        let id = contact["id"].as_str().unwrap_or_default();
        let name = if unseen.contains(id) { None } else { name_of(id) };
        let who = match (name, contact["row"].as_i64()) {
            (Some(name), _) => name,
            (None, Some(row)) => format!("the Contact row {row} adds"),
            (None, None) if unseen.contains(id) => "a Contact you may not see".to_owned(),
            (None, None) => "an existing Contact".to_owned(),
        };
        said.replace(&format!("{{{i}}}"), &who)
    })
}

static LINE_BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r?\n").unwrap_or_else(|_| unreachable!()));

async fn reader_reasons(ctx: &Ctx, place: &Place, mut results: Vec<Value>, sees_file: bool) -> Result<Vec<Value>, Error> {
    let named_in = |r: &Value| r.get("named").and_then(Value::as_array).cloned().unwrap_or_default();
    let told = |r: &Value| r["outcome"] == "updated" || r["warnings"].as_array().is_some_and(|w| !w.is_empty());
    let own = |r: &Value| r["contactId"].as_str().filter(|_| told(r)).map(str::to_owned);
    let ids: IndexSet<String> = results.iter().flat_map(named_in).filter_map(|c| c["id"].as_str().map(str::to_owned)).chain(results.iter().filter_map(own)).collect();
    let ids: Vec<String> = ids.into_iter().collect();
    let unseen: HashSet<String> = unseen_ids(ctx, place, &ids).await?.into_iter().collect();
    let db = db_of(ctx)?;
    let (_, hidden_fields) = fields_for(ctx, db, place).await?;
    let contacts = load_rows(db, place, &ids, false).await?;
    let name_of = |id: &str| contacts.get(id).map(|c| name_of_typed(&without_hidden(&c.typed.to_json(), &hidden_fields))).filter(|name| !name.is_empty());
    for r in &mut results {
        let named = named_in(r);
        let name = match own(r) {
            Some(id) if unseen.contains(&id) => None,
            Some(id) => name_of(&id),
            None => r["name"].as_str().filter(|_| sees_file && !["firstName", "lastName", "email", "phone"].iter().any(|field| hidden_fields.contains(*field))).map(str::to_owned),
        };
        let Some(row) = r.as_object_mut() else { continue };
        row.remove("named");
        row.insert("name".into(), json!(name));
        let warnings = row.get_mut("warnings").and_then(Value::as_array_mut).into_iter().flatten();
        for said in warnings {
            *said = json!(with_names(said.as_str().unwrap_or_default(), &named, &unseen, &name_of));
        }
        if let Some(Value::String(reason)) = row.get_mut("reason") {
            *reason = with_names(reason, &named, &unseen, &name_of);
        }
    }
    Ok(results)
}

fn job_out(row: &madops_base::db::Row, results: Option<Vec<Value>>) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("id".into(), json!(row.string("id")));
    out.insert("status".into(), json!(row.string("status")));
    out.insert("mode".into(), json!(row.string("mode")));
    for key in ["rows", "added", "updated", "rejected", "warned"] {
        out.insert(key.into(), json!(row.i64(key).unwrap_or(0)));
    }
    out.insert("rejectedFileId".into(), json!(row.str("rejected_file_id")));
    out.insert("undone".into(), json!(row.bool("undone").unwrap_or(false)));
    if let Some(written) = row.i64("opt_outs") {
        out.insert("optOuts".into(), json!(written));
    }
    out.insert("verification".into(), verification_out(row));
    if let Some(results) = results {
        out.insert("results".into(), Value::Array(results));
    }
    out
}

pub const IMPORT_OWNER: &str = "contact-import";
pub const IMPORT_KIND: &str = "contact-import";
pub const EXPORT_OWNER: &str = "contact-export";
pub const DATA_EXPORT_OWNER: &str = "contact-data-export";

pub fn import_undo_target() -> Arc<dyn RecordUndoTarget> {
    Arc::new(ContactImportUndo(import_line_target("contact_imports")))
}

const UNDO_OPT_OUTS: &str = "consent.opt-outs.undo-import";
const OPT_OUTS_WRITTEN_SQL: &str = "FROM activity_log_lines l WHERE l.account_id = i.account_id AND l.entry_id = i.entry_id AND l.record_kind = 'consent-entry'";

struct ContactImportUndo(Arc<dyn RecordUndoTarget>);

#[async_trait]
impl RecordUndoTarget for ContactImportUndo {
    fn includes(&self) -> Vec<String> {
        vec![UNDO_OPT_OUTS.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.0.lock_version(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.0.restore(db, place, record_id, state, was, ctx).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        for item in items {
            let written = rows(
                db_of(ctx)?,
                &format!("SELECT (SELECT jsonb_agg(l.record_id) {OPT_OUTS_WRITTEN_SQL}) AS ids FROM contact_imports i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $3"),
                &[text(&place.sub_account_id), text(&place.account_id), text(&item.record_id)],
            )
            .await?;
            let ids: Vec<String> = written.first().map(|row| row.value("ids")).and_then(|ids| ids.as_array().cloned()).unwrap_or_default().iter().filter_map(Value::as_str).map(str::to_owned).collect();
            let standing = item.was.as_ref().is_none_or(Value::is_null);
            for (at, some) in ids.chunks(1000).enumerate() {
                let options = NestedCallOptions { key: Some(format!("import-opt-outs-{}-{at}", item.record_id)), ..NestedCallOptions::default() };
                ctx.tools().call_with(UNDO_OPT_OUTS, json!({ "entryIds": some, "standing": standing }), options).await?.into_result()?;
            }
        }
        Ok(())
    }
}

struct FindContactExport;

#[async_trait]
impl FindExport for FindContactExport {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let job = one(
            db_of(ctx)?,
            "SELECT created_by_kind, created_by_id, created_for, columns FROM contact_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(owner_id)],
        )
        .await?;
        let Some(job) = job else { return Ok(None) };
        let columns: Vec<String> = job.value("columns").as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        Ok(Some(ExportFound {
            made_by: Some(MadeBy { kind: job.str("created_by_kind"), id: job.str("created_by_id"), for_user: job.str("created_for") }),
            holds: Some(ExportHolds { fields: [(KIND.to_owned(), HeldKeys::Keys(columns))].into_iter().collect(), views: None }),
        }))
    }
}

struct FindDataExport;

#[async_trait]
impl FindExport for FindDataExport {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let job = one(
            db_of(ctx)?,
            "SELECT created_by_kind, created_by_id, created_for FROM contact_data_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(owner_id)],
        )
        .await?;
        let Some(job) = job else { return Ok(None) };
        Ok(Some(ExportFound {
            made_by: Some(MadeBy { kind: job.str("created_by_kind"), id: job.str("created_by_id"), for_user: job.str("created_for") }),
            holds: Some(ExportHolds { fields: [(KIND.to_owned(), HeldKeys::Every)].into_iter().collect(), views: None }),
        }))
    }
}

pub fn contact_file_owners() -> Vec<(&'static str, Arc<dyn FileOwner>)> {
    vec![
        (IMPORT_OWNER, import_file_owner("contact_imports")),
        (EXPORT_OWNER, export_owner("contacts", RoleAction::Export, Arc::new(FindContactExport))),
        (DATA_EXPORT_OWNER, export_owner("contacts", RoleAction::Export, Arc::new(FindDataExport))),
    ]
}

fn ask_hash(input: &Value) -> String {
    let asked = json!({ "selection": input.get("selection"), "columns": input.get("columns") });
    let digest = Sha256::digest(canonical_json(&asked).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Debug, Default)]
struct AddressParts {
    lines: Option<Vec<String>>,
    city: Option<String>,
    region: Option<String>,
    postal_code: Option<String>,
    country: Option<String>,
}

fn address_of(parts: &AddressParts, stored: Option<&Value>, address_country: Option<&str>) -> Result<Value, String> {
    let stored_text = |key: &str| stored.and_then(|s| s.get(key)).and_then(Value::as_str).map(str::to_owned);
    let lines: Vec<String> = parts
        .lines
        .clone()
        .or_else(|| stored.and_then(|s| s.get("lines")).and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()))
        .unwrap_or_default();
    if lines.is_empty() {
        return Err(format!("{}: an address needs a street, so its parts were left out.", field_word("address")));
    }
    let Some(code) = parts.country.clone().or_else(|| stored_text("country")).or_else(|| address_country.map(str::to_owned)) else {
        return Err(format!("{}: the row names no country and this Sub-account has none set, so the address was left out.", field_word("address.country")));
    };
    let city = parts.city.clone().or_else(|| stored_text("city")).unwrap_or_default();
    let region = parts.region.clone().or_else(|| stored_text("region"));
    let postal_code = parts.postal_code.clone().or_else(|| stored_text("postalCode"));
    if let Ok(address) = checked_address(&json!({ "lines": lines, "city": city, "region": region, "postalCode": postal_code, "country": code }), "address")
        && postal_address().parse(&address).is_ok()
    {
        return Ok(address);
    }
    Err(format!(
        "{}: more than a Contact's address holds (at most 5 street lines, 200 characters for a city or region, 40 for a postal code), so it was left out.",
        field_word("address")
    ))
}

struct Parsed {
    row: i64,
    typed: Typed,
    fields: JsonObject,
    given: IndexMap<String, String>,
    tag_ids: Vec<String>,
    phone_labels: IndexMap<String, String>,
    warnings: Vec<String>,
    named: Vec<Value>,
    address_parts: Option<AddressParts>,
    address_problem: Option<String>,
    who: String,
    visits: Option<Value>,
}

enum ParsedRow {
    Read(Box<Parsed>),
    Rejected { row: i64, reason: String, who: String },
}

struct Stopped {
    row: i64,
    channel: Option<&'static str>,
    said: String,
    addresses: Vec<Value>,
}

fn kind_word(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::Email => "email",
        ValueKind::Phone => "phone",
    }
}

fn values_of_row(p: &Parsed) -> Vec<(ValueKind, String)> {
    let mut out: Vec<(ValueKind, String)> = p.typed.emails.iter().map(|v| (ValueKind::Email, v.value.clone())).collect();
    out.extend(p.typed.phones.iter().map(|v| (ValueKind::Phone, v.value.clone())));
    out
}

fn in_order(whole: &str) -> String {
    match whole.split_once(',').map(|(last, first)| (js::trim(last), js::trim(first))) {
        Some((last, first)) if !last.is_empty() && !first.is_empty() && !last.contains(' ') && !["inc", "inc.", "llc", "ltd", "ltd."].contains(&js::to_lower(first).as_str()) => format!("{first} {last}"),
        _ => whole.to_owned(),
    }
}

type PersonName = (Option<String>, Option<String>);

pub(crate) fn whole_name((first, last): &PersonName) -> String {
    [first, last].into_iter().flatten().map(String::as_str).collect::<Vec<_>>().join(" ")
}

fn value_key(kind: ValueKind, value: &str) -> String {
    format!("{}:{value}", kind_word(kind))
}

const TAG_MARKS: [char; 2] = [';', ','];

struct RowReader<'a> {
    columns: &'a [madops_base::record::imports::MappedColumn],
    defs: &'a [madops_base::record::FieldDef],
    hidden: &'a BTreeSet<String>,
    country: &'a str,
    address_country: Option<&'a str>,
    cells: CellReader,
    import_tag_ids: &'a [String],
    tag_id_of: &'a HashMap<String, String>,
    stops: &'a [OptOutColumn],
    today: &'a str,
    uncut: &'a [String],
    last_name_first: bool,
}

impl RowReader<'_> {
    fn given(&self, cells: &[String]) -> (RowCells, Vec<String>) {
        let mut read = row_cells(cells, self.columns);
        let mut warnings: Vec<String> = Vec::new();
        let given = &mut read.given;
        if let Some(whole) = given.get("fullName") {
            let split = Some(whole).filter(|_| self.last_name_first).and_then(|whole| split_listed_name(whole)).unwrap_or_else(|| split_name(&in_order(whole)));
            for (key, part) in [("firstName", split.first_name), ("lastName", split.last_name)] {
                if let Some(part) = part {
                    given.entry(key.to_owned()).or_insert(part);
                }
            }
        }
        for key in ["email", "phone", "otherPhone"] {
            if given.get(key).is_some_and(|v| ["-", "--", "?", "n/a", "na", "none", "null", "unknown"].contains(&js::to_lower(v).as_str())) {
                given.shift_remove(key);
            }
        }
        for key in ["phone", "otherPhone"] {
            if let Some((number, kind)) = given.get(key).and_then(|v| phone_and_kind(v)).map(|(number, kind)| (number.to_owned(), one_line(kind))) {
                warnings.push(format!("{}: \"{kind}\" after the number was left out.", field_word(key)));
                given.insert(key.to_owned(), number);
            }
        }
        (read, warnings)
    }

    fn parse(&self, cells: &[String], row: i64, type_readings: &mut BTreeSet<String>) -> Result<ParsedRow, Error> {
        let (RowCells { mut given, custom }, mut warnings) = self.given(cells);
        let who = whole_name(&(given.get("firstName").cloned(), given.get("lastName").cloned()));
        let who = [Some(who), given.get("email").cloned(), given.get("phone").cloned()].into_iter().flatten().find(|w| !w.is_empty()).unwrap_or_default();
        let leave_out = |given: &mut IndexMap<String, String>, warnings: &mut Vec<String>, key: &str, why: &str| {
            warnings.push(format!("{}: {why}, so it was left out.", field_word(key)));
            given.shift_remove(key);
        };
        let check = |given: &mut IndexMap<String, String>, warnings: &mut Vec<String>, key: &str, why: &str, test: &dyn Fn(&str) -> Result<String, madops_base::error::ToolError>| -> Option<String> {
            let value = given.get(key)?.clone();
            match test(&value) {
                Ok(checked) => Some(checked),
                Err(_) => {
                    leave_out(given, warnings, key, why);
                    None
                }
            }
        };
        if let Some(raw) = given.get("type").cloned() {
            let kind = contact_type(&raw);
            if let Some(reading) = type_reading(&raw) {
                type_readings.insert(reading);
            }
            match kind {
                None => leave_out(&mut given, &mut warnings, "type", "not a type (a Contact is a lead or a customer)"),
                Some(kind) => {
                    given.insert("type".into(), kind.to_owned());
                }
            }
        }
        for key in ["firstName", "lastName", "city", "companyName", "source"] {
            if given.get(key).is_some_and(|v| js::len16(v) > TEXT_LIMIT) {
                leave_out(&mut given, &mut warnings, key, &format!("longer than {TEXT_LIMIT} characters"));
            }
        }
        for key in ["phoneLabel", "otherPhoneLabel"] {
            if given.get(key).is_some_and(|v| js::len16(v) > LABEL_LIMIT) {
                leave_out(&mut given, &mut warnings, key, &format!("longer than {LABEL_LIMIT} characters"));
            }
        }
        let country = Some(self.country);
        let email = check(&mut given, &mut warnings, "email", "not a valid email address", &|v| checked_value(ValueKind::Email, v, "email", country));
        let phone = check(&mut given, &mut warnings, "phone", "not a valid phone number (give it with its country code)", &|v| checked_value(ValueKind::Phone, v, "phone", country));
        let other_phone =
            check(&mut given, &mut warnings, "otherPhone", "not a valid phone number (give it with its country code)", &|v| checked_value(ValueKind::Phone, v, "otherPhone", country));
        if let Some(raw) = given.get("dateOfBirth").cloned() {
            match self.cells.date(&raw) {
                Err(why) => leave_out(&mut given, &mut warnings, "dateOfBirth", &why),
                Ok(date) => {
                    given.insert("dateOfBirth".into(), date);
                }
            }
        }
        check(&mut given, &mut warnings, "timeZone", "not a full time zone name (give one like Europe/London)", &|v| checked_time_zone(v, "timeZone"));
        let mut visits = None;
        if let Some(left) = given.get("visits.left").cloned() {
            match (left.parse::<u32>(), given.get("visits.until").map(|day| self.cells.date(day)).transpose()) {
                (Ok(0), _) => {}
                (Ok(1..=1000), Ok(Some(until))) if until.as_str() < self.today => warnings.push(format!("{}: {until} is over, so no visits were added.", field_word("visits.until"))),
                (Ok(left @ 1..=1000), Ok(until)) => {
                    let mut add = json!({ "visits": left, "name": given.get("visits.pack").cloned().unwrap_or_default() });
                    if let Some(until) = until {
                        add["until"] = json!(until);
                    }
                    visits = Some(add);
                }
                (Ok(1..=1000), Err(why)) => warnings.push(format!("{}: {why}, so no visits were added.", field_word("visits.until"))),
                _ => leave_out(&mut given, &mut warnings, "visits.left", "not a whole number up to 1,000"),
            }
        }
        let mut address_parts: Option<AddressParts> = None;
        let street = given.get("address.street").cloned();
        let region = given.get("address.region").cloned();
        let postal_code = given.get("address.postalCode").cloned();
        let named = given.get("address.country").cloned();
        if street.is_some() || region.is_some() || postal_code.is_some() || named.is_some() {
            let code = named.as_deref().map(country_code);
            if code.as_ref().is_some_and(Option::is_none) {
                warnings.push(format!("{}: not a country (give its name or its two-letter code), so the address was left out.", field_word("address.country")));
            } else {
                let lines: Vec<String> = street.as_deref().map_or_else(Vec::new, |s| LINE_BREAK.split(s).map(js::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect());
                address_parts = Some(AddressParts { lines: (!lines.is_empty()).then_some(lines), city: given.get("city").cloned(), region, postal_code, country: code.flatten() });
            }
        }
        let fresh = address_parts.as_ref().map(|parts| address_of(parts, None, self.address_country));
        let row_tags = given.get("tags").map_or_else(Vec::new, |t| listed_tags(t, self.uncut, &TAG_MARKS));
        if row_tags.iter().any(|name| js::len16(name) > 100) {
            warnings.push(format!("{}: a tag name has at most 100 characters, so a longer one was left out.", field_word("tags")));
        }
        let mut tag_ids: Vec<String> = self.import_tag_ids.iter().chain(row_tags.iter().filter_map(|name| self.tag_id_of.get(&js::to_lower(name)))).cloned().collect();
        tag_ids.sort_by(|a, b| js::cmp16(a, b));
        tag_ids.dedup();
        let mut fields = JsonObject::new();
        for (key, value) in &custom {
            let def = self.defs.iter().find(|d| &d.key == key && d.deleted_at.is_none());
            let mut one = JsonObject::new();
            one.insert(key.clone(), def.map_or_else(|| Value::String(value.clone()), |def| self.cells.value(def, value)));
            match apply_values(self.defs, &fields, &one, self.hidden, "fields") {
                Ok(next) => fields = next,
                Err(_) => warnings.push(format!("{}: \"{}\" is not a value this field takes, so it was left out.", def.map_or(key.as_str(), |d| d.name.as_str()), one_line(value))),
            }
        }
        let primary = phone.clone().or_else(|| other_phone.clone());
        let second = if phone.is_none() { None } else { other_phone.clone() };
        let mut input = Map::new();
        input.insert("firstName".into(), json!(given.get("firstName").cloned().unwrap_or_default()));
        let mut put = |key: &str, value: Option<String>| {
            if let Some(value) = value {
                input.insert(key.to_owned(), Value::String(value));
            }
        };
        put("lastName", given.get("lastName").cloned());
        put("type", Some(if given.get("type").map(String::as_str) == Some("customer") { "customer".to_owned() } else { "lead".to_owned() }));
        put("city", given.get("city").cloned());
        put("companyName", given.get("companyName").cloned());
        put("dateOfBirth", given.get("dateOfBirth").cloned());
        put("source", Some(values::text(given.get("source").map(|s| Value::String(s.clone())).as_ref()).unwrap_or_else(|| IMPORT_SOURCE.to_owned())));
        put("timeZone", given.get("timeZone").cloned());
        if let Some(Ok(address)) = &fresh {
            input.insert("address".into(), address.clone());
        }
        let emails = email.map_or_else(Vec::new, |e| with_added(&[], &e));
        let phones = primary.map_or_else(Vec::new, |p| with_added(&[], &p));
        let mut typed = match new_typed_with_values(&Value::Object(input), emails, phones, "") {
            Ok(typed) => typed,
            Err(error) => {
                let mut reason = warnings.clone();
                reason.push(row_reason(error.into())?);
                return Ok(ParsedRow::Rejected { row, reason: reason.join(" "), who });
            }
        };
        if let Some(second) = &second {
            typed.phones = with_added(&typed.phones, second);
            typed.phone = primary_of(&typed.phones);
            typed.confirmed.push(second.clone());
        }
        let mut phone_labels: IndexMap<String, String> = IndexMap::new();
        let first_label = if given.contains_key("phone") { given.get("phoneLabel") } else { given.get("otherPhoneLabel") };
        if let (Some(phone), Some(label)) = (&typed.phone, first_label) {
            phone_labels.insert(phone.clone(), label.clone());
        }
        if let (Some(second), Some(label)) = (&second, given.get("otherPhoneLabel")) {
            phone_labels.insert(second.clone(), label.clone());
        }
        typed.phones = typed.phones.iter().map(|v| ContactValue { label: phone_labels.get(&v.value).cloned().or_else(|| v.label.clone()), ..v.clone() }).collect();
        for (stop, answer) in self.stops.iter().filter_map(|stop| Some((stop, stop.no_in(cells)?))) {
            typed.dnd = next_dnd(&typed.dnd, stop.dnd, true);
            if stop.guessed(answer) {
                warnings.push(format!("{}: \"{}\" is neither yes nor no, so it was read as not to be contacted.", one_line(&stop.column), one_line(answer)));
            }
        }
        let address_problem = match fresh {
            Some(Err(problem)) => Some(problem),
            _ => None,
        };
        Ok(ParsedRow::Read(Box::new(Parsed { row, typed, fields, given, tag_ids, phone_labels, warnings, named: Vec::new(), address_parts, address_problem, who, visits })))
    }
}

fn imported() -> Value {
    came_from(PrincipalKind::Import, Some(&json!({ "via": "import" })))
}

async fn insert_many(db: &Db, place: &Place, contacts: &[(String, Typed)]) -> Result<(), Error> {
    if contacts.is_empty() {
        return Ok(());
    }
    if let [(id, typed)] = contacts {
        insert_contact(db, place, id, typed, &imported()).await?;
        return Ok(());
    }
    let ids: Vec<String> = contacts.iter().map(|(id, _)| id.clone()).collect();
    db.query(
        &format!("INSERT INTO records (sub_account_id, account_id, kind, id) SELECT $1, $2, '{KIND}', unnest($3::uuid[])"),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    let payload: Vec<Value> = contacts
        .iter()
        .map(|(id, t)| {
            json!({
                "id": id,
                "first_name": t.first_name.as_deref().filter(|n| !js::trim(n).is_empty()),
                "last_name": t.last_name,
                "email": t.email,
                "phone": t.phone,
                "emails": values::values_json(&t.emails),
                "phones": values::values_json(&t.phones),
                "type": t.type_,
                "city": t.city,
                "company_name": t.company_name,
                "date_of_birth": t.date_of_birth,
                "address": t.address,
                "time_zone": t.time_zone,
                "source": t.source,
                "dnd": t.dnd,
            })
        })
        .collect();
    db.query(
        "INSERT INTO contacts (sub_account_id, account_id, id, first_name, last_name, email, phone, emails, phones, type, city, company_name, date_of_birth, address, time_zone, source, dnd, attribution)
     SELECT $1, $2, x.id, x.first_name, x.last_name, x.email, x.phone, x.emails, x.phones, x.type, x.city, x.company_name, x.date_of_birth, x.address, x.time_zone, x.source, x.dnd, $4
     FROM jsonb_to_recordset($3::jsonb) AS x(id uuid, first_name text, last_name text, email text, phone text, emails jsonb, phones jsonb, type text, city text,
       company_name text, date_of_birth date, address jsonb, time_zone text, source text, dnd text[])",
        &[text(&place.sub_account_id), text(&place.account_id), text(stringify(&Value::Array(payload))), Param::json(&imported())],
    )
    .await?;
    db.query(
        &format!("INSERT INTO record_state (sub_account_id, account_id, record_id, kind) SELECT $1, $2, unnest($3::uuid[]), '{KIND}'"),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    put_values(db, place, &contacts.iter().map(|(id, t)| (id.as_str(), t)).collect::<Vec<_>>()).await
}

fn event(ctx: &Ctx, kind: &str, record_id: Option<&str>, data: Value) {
    let mut event = BusinessEventInput::new(kind, data.as_object().cloned().unwrap_or_default());
    if let Some(id) = record_id {
        event.record_kind = Some(KIND.to_owned());
        event.record_id = Some(id.to_owned());
    }
    ctx.activity.event(event);
}

async fn add_visits(ctx: &Ctx, visits: Vec<(i64, Value)>, results: &mut [Outcome], file_name: &str, until: Option<&str>) -> Result<(), Error> {
    let mut people: IndexMap<String, (Vec<usize>, Vec<Value>)> = IndexMap::new();
    for (row, pack) in visits {
        let at = (row - 1) as usize;
        let Some(contact_id) = results[at].contact_id.clone() else { continue };
        let (rows, packs) = people.entry(contact_id).or_default();
        rows.push(at);
        packs.push(pack);
    }
    let people: Vec<(String, (Vec<usize>, Vec<Value>))> = people.into_iter().collect();
    for some in people.chunks(1000) {
        let asked: Vec<Value> = some.iter().map(|(id, (_, packs))| json!({ "contactId": id, "packs": packs })).collect();
        let mut add = json!({ "people": asked, "fileName": file_name });
        if let Some(until) = until {
            add["until"] = json!(until);
        }
        let out = ctx.tools().call(ADD_VISITS, add).await?.into_result()?;
        for ((_, (rows, _)), _) in some.iter().zip(out["given"].as_array().into_iter().flatten()).filter(|(_, given)| **given == false) {
            for at in rows {
                results[*at].warnings.get_or_insert_default().push(format!("{}: they have or had visits here, so none were added.", field_word("visits.left")));
            }
        }
    }
    Ok(())
}

async fn import_run(deps: Arc<Deps>, input: Value, ctx: Ctx, check: bool) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    db.query("SET LOCAL plan_cache_mode = force_custom_plan", &[]).await?;
    let mode = input["mode"].as_str().unwrap_or("add").to_owned();
    let file_name = input["fileName"].as_str().unwrap_or("").to_owned();
    let verify_emails = input.get("verifyEmails").and_then(Value::as_bool) == Some(true);
    let same: HashSet<i64> = input.get("samePerson").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_i64).collect();
    if verify_emails && !email_verification(&ctx).await?.0 {
        return Err(forbidden(NOT_AVAILABLE, Some(&format!("{NOT_AVAILABLE_NEXT} Import without verifyEmails meanwhile."))).into());
    }
    let content = node_base64(input["contentBase64"].as_str().unwrap_or(""));
    let mut next_batch = import_batches(&file_name, &content, IMPORT_BATCH, None);
    let first_batch = next_batch.next()?.unwrap_or_default();
    let header: Vec<String> = first_batch.first().cloned().unwrap_or_default();
    if first_batch.len() <= 1 {
        return Err(no_rows_in(&file_name).into());
    }
    let given_mapping = input.get("mapping").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut mapping: Map<String, Value> = Map::new();
    let mut stops: Vec<OptOutColumn> = Vec::new();
    for column in js_keys(&given_mapping) {
        let target = &given_mapping[column];
        if let Some(stop) = opt_out_column((&file_name, &content), &header, column, target)? {
            stops.push(stop);
            mapping.insert(column.clone(), Value::Null);
            continue;
        }
        let Some(new_field) = target.get("newField") else {
            mapping.insert(column.clone(), target.clone());
            continue;
        };
        column_index(&header, column)?;
        if check {
            mapping.insert(column.clone(), Value::Null);
            continue;
        }
        let name = new_field.get("name").and_then(Value::as_str).unwrap_or("");
        let made = ctx
            .tools()
            .call_with(
                "custom-fields.create",
                json!({ "kind": KIND, "name": name, "type": new_field.get("type") }),
                NestedCallOptions { key: Some(format!("import-column:{column}")), ..NestedCallOptions::default() },
            )
            .await?
            .into_result();
        match made {
            Ok(made) => {
                mapping.insert(column.clone(), made.get("key").cloned().unwrap_or(Value::Null));
            }
            Err(error) => {
                if error.code == ErrorCode::Forbidden {
                    return Err(forbidden(&error.message, None).into());
                }
                let joined = error.fields.as_ref().map(|f| f.iter().map(|p| p.message.clone()).collect::<Vec<_>>().join(" ")).unwrap_or_default();
                let detail = if joined.is_empty() { error.message.clone() } else { joined };
                return Err(invalid(format!("mapping.{column}"), format!("The new field \"{name}\" could not be added: {detail}")).into());
            }
        }
    }
    let left = left_out((&file_name, &content), &header, &stops)?;
    let anyway: Vec<&str> = input["messageAnyway"].as_array().into_iter().flatten().filter_map(Value::as_str).map(js::trim).collect();
    let untold: Vec<&LeftOut> = left.iter().filter(|column| !check && !anyway.contains(&column.column.as_str())).collect();
    if let Some(first) = untold.first() {
        let told = untold.iter().map(|column| column.told()).collect::<Vec<_>>().join(" ");
        return Err(invalid(format!("mapping.{}", first.column), format!("{told} Nothing was imported. To import and still send these people messages, name the column in messageAnyway.")).into());
    }
    let (defs, hidden) = fields_for(&ctx, db, &place).await?;
    let unseen_own = hidden_own(&hidden);
    let field_of = |target: &str| import_only(target).map_or_else(|| target.to_owned(), str::to_owned);
    let hides_field = |field: &str| hidden.contains(field) || unseen_own.contains(field);
    let hides = |target: &str| if target == "fullName" { hides_field("firstName") || hides_field("lastName") } else { hides_field(&field_of(target)) };
    let skips = |c: &str| !stops.iter().any(|stop| stop.column == js::trim(c)) && mapping[c].as_str().is_some_and(&hides);
    let skipped: Vec<String> = js_keys(&mapping).into_iter().filter(|c| skips(c.as_str())).cloned().collect();
    let mut import_warnings: Vec<String> = if skipped.is_empty() {
        Vec::new()
    } else {
        let one = skipped.len() == 1;
        vec![format!(
            "{} {} {} skipped: your Role can't see the field {}.",
            if one { "Column" } else { "Columns" },
            skipped.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", "),
            if one { "was" } else { "were" },
            if one { "it fills" } else { "they fill" }
        )]
    };
    let shown_mapping: Map<String, Value> = js_keys(&mapping).into_iter().map(|c| (c.clone(), if skipped.contains(c) { Value::Null } else { mapping[c.as_str()].clone() })).collect();
    import_warnings.extend(left.iter().map(|column| format!("Column \"{}\" was left out: {} said no in it and can still be sent messages.", one_line(&column.column), column.rows)));
    let custom_known = |key: &str| defs.iter().any(|d| d.key == key);
    let columns = mapped_columns(&header, &shown_mapping, &ColumnTargets { standard: &IMPORT_TARGETS, custom: &custom_known, hidden: &hides, unknown: None })?;
    let mut row_tag_names: Vec<String> = Vec::new();
    let uncut = uncut_tags(db, &place).await?;
    if let Some(tags_column) = columns.iter().find(|c| c.field.as_deref() == Some("tags")) {
        let mut seen: HashSet<String> = HashSet::new();
        let mut read = import_batches(&file_name, &content, IMPORT_BATCH, Some(tags_column.index));
        let mut at_start = true;
        while let Some(batch) = read.next()? {
            for cells in batch.iter().skip(usize::from(at_start)) {
                for name in listed_tags(cells.first().map_or("", String::as_str), &uncut, &TAG_MARKS) {
                    if js::len16(&name) > 100 || seen.contains(&js::to_lower(&name)) {
                        continue;
                    }
                    seen.insert(js::to_lower(&name));
                    row_tag_names.push(name);
                }
            }
            at_start = false;
        }
    }
    let given_tags: Vec<String> = input.get("tags").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let names = tag_names(&given_tags, "tags")?;
    let mut wanted = names.clone();
    wanted.extend(row_tag_names.iter().filter(|name| !names.iter().any(|n| js::to_lower(n) == js::to_lower(name))).cloned());
    let tag_id_of: HashMap<String, String> = if check {
        wanted.iter().map(|name| (js::to_lower(name), name.clone())).collect()
    } else {
        let tags = ensure_tags(db, &place, &wanted, &mut |tag| log_new_tag(&ctx, tag)).await?;
        wanted.iter().zip(&tags).map(|(name, t)| (js::to_lower(name), t.id.clone())).collect()
    };
    let settings = load_settings(db, &place, false).await?;
    let order: [ValueKind; 2] = if settings.match_first == "email" { [ValueKind::Email, ValueKind::Phone] } else { [ValueKind::Phone, ValueKind::Email] };
    let country = phone_country(db, &place).await?;
    let address_country = place_country(db, &place).await?;
    let cells = CellReader::new(input.get("dateOrder"), address_country.as_deref());
    let today = place_today(db, &place, ctx.now()).await?;
    let visits_until = input.get("visitsUntil").and_then(Value::as_str);
    if visits_until.is_some_and(|day| day < today.as_str()) {
        return Err(invalid("visitsUntil", "The date must be today or later.").into());
    }
    let mut type_readings: BTreeSet<String> = BTreeSet::new();
    if settings.duplicates == "not-allowed" && !check {
        lock_all_values(db, &place).await?;
    }
    let import_tag_ids: Vec<String> = names.iter().filter_map(|name| tag_id_of.get(&js::to_lower(name))).collect::<IndexSet<_>>().into_iter().cloned().collect();
    let mut last_name_first = false;
    if let Some(names) = columns.iter().find(|c| c.field.as_deref() == Some("fullName")) {
        let (mut turned, mut all) = (0, 0);
        let mut read = import_batches(&file_name, &content, IMPORT_BATCH, Some(names.index));
        let mut at_start = true;
        while let Some(batch) = read.next()? {
            for name in batch.iter().skip(usize::from(at_start)).filter_map(|cells| cells.first()).filter(|name| !js::trim(name).is_empty()) {
                all += 1;
                turned += usize::from(person_name::last_name_first(name));
            }
            at_start = false;
        }
        last_name_first = turned * 2 > all;
    }
    let reader = RowReader {
        columns: &columns,
        defs: &defs,
        hidden: &hidden,
        country: &country,
        address_country: address_country.as_deref(),
        cells,
        import_tag_ids: &import_tag_ids,
        tag_id_of: &tag_id_of,
        stops: &stops,
        today: &today,
        uncut: &uncut,
        last_name_first,
    };
    let mut stopped: Vec<Stopped> = Vec::new();
    let mut visits: Vec<(i64, Value)> = Vec::new();

    let mut held: HashMap<String, Vec<String>> = HashMap::new();
    let mut shown: HashSet<String> = HashSet::new();
    let mut names_of: HashMap<String, PersonName> = HashMap::new();
    let mut dnd_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut heard: HashMap<String, Vec<String>> = HashMap::new();
    let mut now_given: HashSet<String> = HashSet::new();
    let mut with_email: HashSet<String> = HashSet::new();
    let unread_email = skipped.iter().any(|c| mapping[c.as_str()] == "email");
    let mut names_by_phone: Option<HashMap<String, Vec<String>>> = None;
    let mut added_row: HashMap<String, i64> = HashMap::new();
    let holder_of = |holders: &[String], shown: &HashSet<String>| -> String { holders.iter().find(|id| shown.contains(*id)).or(holders.first()).cloned().unwrap_or_default() };

    let mut results: Vec<Outcome> = Vec::new();
    let mut to_update: Vec<(Box<Parsed>, String, usize)> = Vec::new();
    let mut seen_in_file: HashMap<String, i64> = HashMap::new();
    let mut rejected_cells: IndexMap<i64, Vec<String>> = IndexMap::new();
    let owner = default_owner(&ctx);
    let mut tagged = false;
    let mut row_count: i64 = 0;
    let mut added_count: usize = 0;
    let mut added_ids: Vec<String> = Vec::new();
    let mut indexed = false;

    let room = if check { None } else { Some(plan_room(&ctx, RoomKind::Contact, None).await?) };
    let mut room_left = room.as_ref().and_then(|room| room.left);
    let mut known: Vec<Value> = Vec::new();
    let mut reached = 0;
    let mut tag_people: IndexMap<String, i64> = IndexMap::new();
    let mut pending: Option<Vec<Vec<String>>> = Some(first_batch.into_iter().skip(1).collect());
    while let Some(lines) = pending {
        let first_row = row_count + 1;
        row_count += lines.len() as i64;
        let mut parsed: Vec<ParsedRow> = Vec::with_capacity(lines.len());
        for cells in &lines {
            let row = first_row + parsed.len() as i64;
            parsed.push(reader.parse(cells, row, &mut type_readings)?);
        }
        let mut asked: IndexMap<String, (&'static str, String)> = IndexMap::new();
        for (p, cells) in parsed.iter().zip(&lines) {
            let ParsedRow::Read(p) = p else { continue };
            visits.extend(p.visits.clone().map(|add| (p.row, add)));
            for (stop, answer) in stops.iter().filter_map(|stop| Some((stop, stop.no_in(cells)?))) {
                if stopped.iter().rev().take_while(|s| s.row == p.row).any(|s| s.channel == stop.channel) {
                    continue;
                }
                let addresses = values_of_row(p).into_iter().map(|(kind, value)| json!({ kind_word(kind): value })).collect();
                stopped.push(Stopped { row: p.row, channel: stop.channel, said: stop.why(&file_name, answer), addresses });
            }
            for (kind, value) in values_of_row(p) {
                let key = value_key(kind, &value);
                let said = dnd_of.entry(key.clone()).or_default();
                *said = next_dnd(said, &p.typed.dnd, true);
                if !held.contains_key(&key) {
                    asked.insert(key, (kind_word(kind), value));
                }
            }
        }
        let asked_values: Vec<(&str, String)> = asked.values().map(|(k, v)| (*k, v.clone())).collect();
        let existing = holders(db, &place, &asked_values, &[], true).await?;
        let mut ids: IndexSet<String> = IndexSet::new();
        for (key, matches) in existing {
            ids.extend(matches.iter().cloned());
            held.insert(key, matches);
        }
        let ids: Vec<String> = ids.into_iter().collect();
        for (id, record) in find_records(db, &place, &ids, false).await? {
            if can_see(&ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids) {
                shown.insert(id);
            }
        }
        let named = rows(
            db,
            "SELECT id, first_name, last_name, emails, dnd FROM contacts WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
        )
        .await?;
        names_of.extend(named.iter().map(|r| (r.string("id"), (r.str("first_name"), r.str("last_name")))));
        with_email.extend(named.iter().filter(|r| !values_from(&r.value("emails")).is_empty()).map(|r| r.string("id")));
        for r in &named {
            let now = dnd_of.entry(r.string("id")).or_default();
            *now = next_dnd(now, &strings(&r.value("dnd")).unwrap_or_default(), true);
        }
        let on_file: Vec<NamedContact> = named.iter().map(|r| (r.string("id"), r.str("first_name"), r.str("last_name"))).collect();
        let only_heard = heard_names(db, &place, &on_file).await?;
        heard.extend(named.iter().filter(|r| only_heard.contains(&r.string("id")) && !now_given.contains(&r.string("id"))).map(|r| (r.string("id"), values_from(&r.value("emails")).into_iter().map(|e| e.value).collect())));
        let nameless = |p: &ParsedRow| matches!(p, ParsedRow::Read(p) if p.typed.phone.is_some() && !p.given.contains_key("firstName") && !p.given.contains_key("lastName"));
        let unsure = !only_heard.is_empty() || on_file.iter().any(|(_, first, last)| first.is_none() && last.is_none()) || parsed.iter().any(nameless);
        if unsure && names_by_phone.is_none() {
            let mut names: HashMap<String, Vec<String>> = HashMap::new();
            let mut read = import_batches(&file_name, &content, IMPORT_BATCH, None);
            let mut at_start = true;
            while let Some(batch) = read.next()? {
                for cells in batch.iter().skip(usize::from(at_start)) {
                    let given = reader.given(cells).0.given;
                    let name = whole_name(&(given.get("firstName").cloned(), given.get("lastName").cloned()));
                    for value in ["phone", "otherPhone"].iter().filter_map(|key| checked_value(ValueKind::Phone, given.get(*key)?, key, Some(&country)).ok()) {
                        let names = names.entry(value).or_default();
                        if !name.is_empty() && !names.contains(&name) {
                            names.push(name.clone());
                        }
                    }
                }
                at_start = false;
            }
            names_by_phone = Some(names);
        }
        let mut to_add: Vec<(String, Box<Parsed>)> = Vec::new();
        let mut reject = |results: &mut Vec<Outcome>, row: i64, reason: String, named: Vec<Value>, who: &str| {
            results.push(Outcome { row, outcome: "rejected", contact_id: None, reason: Some(reason), warnings: None, named, who: Some(who.to_owned()).filter(|w| !w.is_empty()) });
            rejected_cells.insert(row, lines.get((row - first_row) as usize).cloned().unwrap_or_default());
        };
        for p in parsed {
            let mut p = match p {
                ParsedRow::Rejected { row, reason, who } => {
                    reject(&mut results, row, reason, Vec::new(), &who);
                    continue;
                }
                ParsedRow::Read(p) => p,
            };
            let mut given_name: PersonName = (p.given.get("firstName").cloned(), p.given.get("lastName").cloned());
            let row_name = whole_name(&given_name);
            let same_person = same.contains(&p.row);
            let mut matches: IndexMap<&'static str, String> = IndexMap::new();
            let seen = |kind: ValueKind, value: &str| held.get(&value_key(kind, value)).into_iter().flatten().filter(|id| shown.contains(*id));
            let by_phone = |value: &str, further: bool| {
                let unnamed = |id: &String| heard.get(id).is_some_and(|emails| emails.is_empty() || p.typed.email.as_ref().is_none_or(|e| emails.contains(e)));
                let two = |a: &str, b: &str| another_name(a, b) && another_name(b, a);
                let couple = !further
                    && names_by_phone.as_ref().and_then(|names| names.get(value)).is_some_and(|names| {
                        if row_name.is_empty() { names.iter().enumerate().any(|(i, a)| names[..i].iter().any(|b| two(a, b))) } else { names.iter().any(|name| two(name, &row_name)) }
                    });
                let people: Vec<(String, String)> = seen(ValueKind::Phone, value).map(|id| (id.clone(), names_of.get(id).filter(|_| couple || !unnamed(id)).map(whole_name).unwrap_or_default())).collect();
                let may_be = |id: &String, name: &String| !row_name.is_empty() && !name.is_empty() && !unread_email && !(p.typed.email.is_some() && with_email.contains(id));
                let named: Vec<(String, String)> = people.iter().filter(|(id, name)| if further { may_be(id, name) } else { !couple || !(name.is_empty() || row_name.is_empty()) }).cloned().collect();
                person_named(&row_name, &named).or(people.first().map(|(id, _)| id).filter(|_| same_person)).cloned()
            };
            for kind in order {
                let holder = match kind {
                    ValueKind::Email => p.typed.email.as_ref().and_then(|value| seen(kind, value).next().cloned()),
                    ValueKind::Phone => p.typed.phone.as_ref().and_then(|value| by_phone(value, false)),
                };
                if let Some(holder) = holder {
                    matches.insert(kind_word(kind), holder);
                }
            }
            if matches.is_empty()
                && let Some(holder) = p.typed.phones.iter().skip(1).find_map(|phone| by_phone(&phone.value, true))
            {
                matches.insert(kind_word(ValueKind::Phone), holder);
            }
            let mut distinct: Vec<String> = Vec::new();
            for id in matches.values() {
                if !distinct.contains(id) {
                    distinct.push(id.clone());
                }
            }
            if distinct.len() > 1 {
                let first = kind_word(order[0]);
                let second = kind_word(order[1]);
                let reason = format!(
                    "The row matches {} by {first} and {} by {second}, two different Contacts.",
                    name_later(&mut p.named, matches.get(first).map_or("", String::as_str), &added_row),
                    name_later(&mut p.named, matches.get(second).map_or("", String::as_str), &added_row)
                );
                reject(&mut results, p.row, reason, p.named, &p.who);
                continue;
            }
            if let Some(found) = distinct.first()
                && (mode != "add" || same_person)
            {
                let known_name = names_of.get(found).map(whole_name).unwrap_or_default();
                if !row_name.is_empty() && heard.remove(found).is_some() {
                    names_of.remove(found);
                    now_given.insert(found.clone());
                }
                if same_person && !matches.contains_key("email") && names_of.get(found).is_some_and(|name| !whole_name(name).is_empty()) {
                    given_name = (None, None);
                    p.given.retain(|key, _| !["fullName", "firstName", "lastName"].contains(&key.as_str()));
                }
                let name = names_of.entry(found.clone()).or_default();
                let (was, given) = (folded(name.0.as_deref().unwrap_or("")), folded(given_name.0.as_deref().unwrap_or("")));
                if !matches.contains_key("email") && was != given && was.starts_with(&given) {
                    given_name.0 = None;
                    p.given.shift_remove("firstName");
                }
                *name = (given_name.0.or(name.0.take()), given_name.1.or(name.1.take()));
                for (kind, value) in values_of_row(&p) {
                    let holders = held.entry(value_key(kind, &value)).or_default();
                    if holders.is_empty() {
                        holders.push(found.clone());
                    } else if !holders.contains(found) {
                        let holder = name_later(&mut p.named, &holder_of(holders, &shown), &added_row);
                        p.warnings.push(format!("{holder} already has this {}, so it was left out.", kind_word(kind)));
                    }
                }
                if p.typed.email.is_some() {
                    with_email.insert(found.clone());
                }
                let now = dnd_of.entry(found.clone()).or_default();
                *now = next_dnd(now, &p.typed.dnd, true);
                for tag in &p.tag_ids {
                    *tag_people.entry(tag.clone()).or_default() += 1;
                }
                if same_person && let Some((by, _)) = matches.first() {
                    known.push(json!({ "row": p.row, "name": row_name, "by": by, "contactId": found, "contactName": known_name }));
                }
                results.push(Outcome { row: p.row, outcome: "updated", contact_id: Some(found.clone()), reason: None, warnings: Some(p.warnings.clone()), named: p.named.clone(), who: None });
                let at = results.len() - 1;
                to_update.push((p, found.clone(), at));
                continue;
            }
            if mode == "update" {
                let other = p.typed.phone.as_ref().and_then(|v| held.get(&value_key(ValueKind::Phone, v))).and_then(|h| h.iter().find(|id| shown.contains(*id)));
                let reason = match other {
                    Some(id) => format!("{} has this phone under a different name, and this import only updates.", name_later(&mut p.named, id, &added_row)),
                    None => "No Contact matches this row by email or phone, and this import only updates.".to_owned(),
                };
                reject(&mut results, p.row, reason, p.named, &p.who);
                continue;
            }
            let values = values_of_row(&p);
            if settings.duplicates == "not-allowed" {
                if let Some((kind, value)) = values.iter().find(|(k, v)| seen_in_file.contains_key(&value_key(*k, v))) {
                    let earlier = seen_in_file.get(&value_key(*kind, value)).copied().unwrap_or(0);
                    reject(&mut results, p.row, format!("Row {earlier} has the same {}, and this Sub-account does not allow duplicates.", kind_word(*kind)), Vec::new(), &p.who);
                    continue;
                }
                if let Some((kind, value)) = values.iter().find(|(k, v)| held.get(&value_key(*k, v)).is_some_and(|h| !h.is_empty())) {
                    let holders = held.get(&value_key(*kind, value)).map_or(&[][..], Vec::as_slice);
                    let holder = name_later(&mut p.named, &holder_of(holders, &shown), &added_row);
                    reject(&mut results, p.row, format!("{holder} already has this {}, and this Sub-account does not allow duplicates.", kind_word(*kind)), p.named, &p.who);
                    continue;
                }
            }
            if let Err(error) = check_required(&defs, &p.fields, "fields", None) {
                p.warnings.push(format!("{} This Contact was added without it.", error.message));
            }
            if let Some(room) = room.as_ref().filter(|_| room_left.is_some_and(|left| left <= 0)) {
                reject(&mut results, p.row, room.message.clone(), Vec::new(), &p.who);
                continue;
            }
            if let Some(left) = room_left.as_mut() {
                *left -= 1;
            }
            let id = uuidv7();
            let theirs = values.iter().map(|(kind, value)| value_key(*kind, value)).flat_map(|key| held.get(&key).cloned().unwrap_or_default().into_iter().chain([key])).filter_map(|of| dnd_of.get(&of)).fold(p.typed.dnd.clone(), |all, theirs| next_dnd(&all, theirs, true));
            if theirs != p.typed.dnd {
                p.typed.dnd = theirs;
                p.warnings.push("Someone with the same email or phone is not to be contacted, so this Contact has Do Not Disturb on too.".to_owned());
            }
            dnd_of.insert(id.clone(), p.typed.dnd.clone());
            if p.typed.email.is_some() {
                with_email.insert(id.clone());
            }
            let holder = values.iter().find_map(|(kind, value)| {
                let holders = held.get(&value_key(*kind, value))?;
                holders.iter().find(|h| shown.contains(*h) && !added_row.contains_key(*h)).map(|h| (kind_word(*kind), h.clone()))
            });
            if let Some((by, contact_id)) = holder {
                let name = names_of.get(&contact_id).map(whole_name).unwrap_or_default();
                known.push(json!({ "row": p.row, "name": row_name, "by": by, "contactId": contact_id, "contactName": name }));
            }
            if !values.is_empty() {
                reached += 1;
                for tag in &p.tag_ids {
                    *tag_people.entry(tag.clone()).or_default() += 1;
                }
            }
            for (kind, value) in &values {
                let key = value_key(*kind, value);
                seen_in_file.entry(key.clone()).or_insert(p.row);
                let holders = held.entry(key).or_default();
                if mode != "add" && holders.iter().any(|h| shown.contains(h)) {
                    let holder = name_later(&mut p.named, &holder_of(holders, &shown), &added_row);
                    p.warnings.push(format!("{holder} already has this {}, so this row was added as a separate Contact.", kind_word(*kind)));
                }
                holders.push(id.clone());
            }
            shown.insert(id.clone());
            names_of.insert(id.clone(), given_name);
            added_row.insert(id.clone(), p.row);
            if let Some(problem) = p.address_problem.clone() {
                p.warnings.push(problem);
            }
            results.push(Outcome { row: p.row, outcome: "added", contact_id: Some(id.clone()), reason: None, warnings: Some(p.warnings.clone()), named: p.named.clone(), who: None });
            to_add.push((id, p));
        }

        if check {
            pending = next_batch.next()?;
            continue;
        }
        for batch in to_add.chunks(1000) {
            let inserted: Vec<(String, Typed)> = batch.iter().map(|(id, p)| (id.clone(), p.typed.clone())).collect();
            insert_many(db, &place, &inserted).await?;
            let pairs: Vec<(String, String)> = batch.iter().flat_map(|(id, p)| p.tag_ids.iter().map(move |t| (id.clone(), t.clone()))).collect();
            if !pairs.is_empty() {
                tagged = true;
                let records: Vec<String> = pairs.iter().map(|(r, _)| r.clone()).collect();
                let tag_ids: Vec<String> = pairs.iter().map(|(_, t)| t.clone()).collect();
                db.query(
                    "INSERT INTO record_tags (sub_account_id, account_id, record_id, tag_id)
               SELECT $1, $2, r, t FROM unnest($3::uuid[], $4::uuid[]) AS x(r, t) ON CONFLICT DO NOTHING",
                    &[text(&place.sub_account_id), text(&place.account_id), Param::array(&records), Param::array(&tag_ids)],
                )
                .await?;
            }
            let added: Vec<AddedRecord> = batch.iter().map(|(id, p)| AddedRecord { id: id.clone(), fields: p.fields.clone() }).collect();
            if set_added_state(db, &place, KIND, &added, &defs, owner.as_deref()).await? {
                indexed = true;
            }
            for (id, p) in batch {
                let mut shared = empty_state();
                shared.owner_id = owner.clone();
                shared.tag_ids = p.tag_ids.clone();
                shared.fields = p.fields.clone();
                log_contact(&ctx, id, None, &ContactState { typed: p.typed.clone(), shared, version: 1, attached: None, score: None });
                event(&ctx, "contacts.created", Some(id), json!({ "contactId": id, "source": p.typed.source }));
            }
        }

        added_ids.extend(to_add.iter().map(|(id, _)| id.clone()));
        added_count += to_add.len();
        pending = next_batch.next()?;
    }

    if check {
        let tags: Vec<Value> = tag_people.iter().map(|(tag, people)| json!({ "tag": tag, "people": people })).collect();
        let answer = ctx.tools().call("workflows.starts.check", json!({ "added": reached, "tags": tags })).await?.into_result();
        let workflows = match answer {
            Ok(answer) => answer["workflows"].clone(),
            Err(error) if error.code == ErrorCode::UnknownTool => json!([]),
            Err(error) => return Err(error.into()),
        };
        let endless: Vec<String> = visits.iter().filter(|(_, pack)| pack["until"].is_null()).filter_map(|(_, pack)| pack["name"].as_str().map(str::to_owned)).collect::<IndexSet<_>>().into_iter().collect();
        let mut asks_day = false;
        for some in endless.chunks(1000) {
            asks_day |= ctx.tools().call(CHECK_VISITS, json!({ "names": some })).await?.into_result()?["last"] == false;
        }
        return Ok(json!({ "known": known, "workflows": workflows, "visitsUntil": asks_day, "optOuts": left.iter().map(|column| json!({ "column": column.column, "stop": column.stop, "answers": column.answers, "rows": column.rows })).collect::<Vec<_>>() }));
    }

    link_to_companies(&ctx, &added_ids, "import").await?;

    for (mut p, id, at) in to_update {
        let current = visible_contact(&ctx, &place, &id, true, false).await?;
        let mut next = typed_of(&current.row);
        let given_text = |key: &str| values::text(p.given.get(key).map(|v| Value::String(v.clone())).as_ref());
        let given_name: PersonName = (given_text("firstName"), given_text("lastName"));
        if !p.given.contains_key("fullName") || whole_name(&given_name) != whole_name(&(next.first_name.clone(), next.last_name.clone())) {
            next.first_name = given_name.0.or(next.first_name);
            next.last_name = given_name.1.or(next.last_name);
        }
        if let Some(value) = given_text("city") {
            next.city = Some(value);
        }
        if let Some(value) = given_text("companyName") {
            next.company_name = Some(value);
        }
        if let Some(value) = given_text("source") {
            next.source = Some(value);
        }
        if let Some(kind) = p.given.get("type").filter(|t| *t == "lead" || *t == "customer") {
            next.type_ = kind.clone();
        }
        if p.typed.date_of_birth.is_some() {
            next.date_of_birth = p.typed.date_of_birth.clone();
        }
        if p.typed.time_zone.is_some() {
            next.time_zone = p.typed.time_zone.clone();
        }
        if let Some(parts) = &p.address_parts {
            match address_of(parts, next.address.as_ref(), address_country.as_deref()) {
                Ok(address) => next.address = Some(address),
                Err(problem) => {
                    p.warnings.push(problem);
                }
            }
        }
        next.dnd = next_dnd(&next.dnd, &p.typed.dnd, true);
        let turned_on: Vec<&String> = next.dnd.iter().filter(|c| !current.row.typed.dnd.contains(c)).collect();
        if !turned_on.is_empty() {
            event(&ctx, "contacts.dnd.changed", Some(&id), json!({ "contactId": id, "channels": turned_on, "on": true }));
        }
        for (kind, value) in values_of_row(&p) {
            if held.get(&value_key(kind, &value)).is_some_and(|h| h.contains(&id)) {
                let (list, of_row) = match kind {
                    ValueKind::Email => (&next.emails, &p.typed.email),
                    ValueKind::Phone => (&next.phones, &p.typed.phone),
                };
                if of_row.as_ref() == Some(&value) && !list.is_empty() && !list.iter().any(|v| v.value == value) {
                    p.warnings.push(format!("The file has another {}: it was added as a further one, and the main one stays.", kind_word(kind)));
                }
                match kind {
                    ValueKind::Email => next.emails = with_added(&next.emails, &value),
                    ValueKind::Phone => next.phones = with_added(&next.phones, &value),
                }
            }
        }
        if let Some(result) = results.get_mut(at) {
            result.warnings = Some(p.warnings.clone());
        }
        next.phones = next.phones.iter().map(|v| ContactValue { label: p.phone_labels.get(&v.value).cloned().or_else(|| v.label.clone()), ..v.clone() }).collect();
        next.email = primary_of(&next.emails);
        next.phone = primary_of(&next.phones);
        next.confirm_added(&current.row.typed);
        let mut shared = state_of(&current.record.shared());
        for (key, value) in &p.fields {
            shared.fields.insert(key.clone(), value.clone());
        }
        let mut seen: HashSet<_> = shared.tag_ids.iter().collect();
        let added: Vec<_> = p.tag_ids.iter().filter(|tag| seen.insert(tag)).cloned().collect();
        shared.tag_ids.extend(added);
        shared.tag_ids.sort_by(|a, b| js::cmp16(a, b));
        save_contact(&ctx, db, &place, &current, &next, &shared, &defs, None).await?;
        if now_given.contains(&id) {
            remember_name(db, &place, &(id.clone(), next.first_name.clone(), next.last_name.clone()), false).await?;
        }
    }

    let withdrawals: Vec<Value> = stopped
        .iter()
        .map(|stop| {
            let mut out = json!({ "destinations": stop.addresses, "note": stop.said });
            if let Some(id) = &results[(stop.row - 1) as usize].contact_id {
                out["contactId"] = json!(id);
            }
            if let Some(channel) = stop.channel {
                out["channel"] = json!(channel);
            }
            out
        })
        .collect();
    for (at, rows) in withdrawals.chunks(1000).enumerate() {
        let options = NestedCallOptions { key: Some(format!("opt-outs-{at}")), ..NestedCallOptions::default() };
        ctx.tools().call_with(OPT_OUTS_IMPORT, json!({ "rows": rows }), options).await?.into_result()?;
    }
    if !stops.is_empty() {
        let rows = stopped.iter().map(|stop| stop.row).collect::<HashSet<_>>().len();
        let names = stops.iter().map(|stop| format!("\"{}\"", stop.column)).collect::<Vec<_>>().join(", ");
        import_warnings.push(match rows {
            0 => format!("{names}: no row says not to be contacted."),
            _ if stops.iter().any(OptOutColumn::by_agreement) => format!("{names}: {rows} {} not to be contacted, and that is kept.", if rows == 1 { "row is" } else { "rows are" }),
            1 => format!("{names}: 1 row says not to be contacted, and that is kept."),
            _ => format!("{names}: {rows} rows say not to be contacted, and that is kept."),
        });
    }

    add_visits(&ctx, visits, &mut results, &file_name, visits_until).await?;
    if added_count >= LARGE_IMPORT {
        let mut tables: Vec<String> = ["records", "contacts", "contact_values", "record_state", "search_values"].iter().map(|t| (*t).to_owned()).collect();
        if tagged {
            tables.push("record_tags".into());
        }
        if indexed {
            tables.push("custom_field_index".into());
        }
        refresh_statistics(db, &tables).await?;
    }
    let updated_count = results.iter().filter(|r| r.outcome == "updated").count();
    let rejected_count = rejected_cells.len();
    let warned = results.iter().filter(|r| r.outcome != "rejected" && r.warnings.as_ref().is_some_and(|w| !w.is_empty())).count();
    let id = uuidv7();
    let unseen: HashSet<String> = results.iter().flat_map(|r| &r.named).filter_map(|c| c["id"].as_str()).filter(|id| !shown.contains(*id)).map(str::to_owned).collect();
    let rejected_reason = |r: &Outcome| r.reason.as_deref().map(|reason| with_names(reason, &r.named, &unseen, &|_| None));
    let rejected_rows: Vec<RejectedRow> =
        results.iter().filter(|r| r.outcome == "rejected").map(|r| RejectedRow { row: r.row, reason: rejected_reason(r), cells: rejected_cells.get(&r.row).cloned().unwrap_or_default() }).collect();
    let files = deps.files()?;
    let rejected_file_id =
        madops_base::record::imports::add_rejected_file(&ctx, files.as_ref(), RejectedFile { owner_kind: IMPORT_OWNER, owner_id: &id, file_name: &file_name, header: &header, rows: &rejected_rows, reason_last: false })
            .await?;
    let stored: Vec<Value> = results.iter().map(|r| r.to_json(false)).collect();
    db.query(
        "INSERT INTO contact_imports (sub_account_id, account_id, id, file_name, mode, status, rows, added, updated, rejected, results, created_by_kind, created_by_id, entry_id,
           rejected_file_id, created_for, warned)
         VALUES ($1, $2, $3, $4, $5, 'finished', $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(&file_name),
            text(&mode),
            Param::from(row_count),
            Param::from(added_count),
            Param::from(updated_count),
            Param::from(rejected_count),
            text(stringify(&Value::Array(stored))),
            text(ctx.tenant.principal.kind.as_str()),
            text(&ctx.tenant.principal.id),
            text(ctx.activity.entry_id()),
            Param::from(rejected_file_id.clone()),
            Param::from(acting_user(&ctx.tenant)),
            Param::from(warned),
        ],
    )
    .await?;
    let counts = json!({ "added": added_count, "updated": updated_count, "rejected": rejected_count });
    ctx.activity.change(ChangeLine::new(
        IMPORT_KIND,
        &id,
        None,
        json!({ "fileName": file_name, "mode": mode, "rows": row_count, "added": added_count, "updated": updated_count, "rejected": rejected_count, "rejectedFileId": rejected_file_id })
            .as_object()
            .cloned(),
        None,
        IMPORT_LINE_VERSION,
    ));
    event(
        &ctx,
        "contacts.imported",
        None,
        json!({ "importId": id, "fileName": file_name, "rows": row_count, "added": added_count, "updated": updated_count, "rejected": rejected_count }),
    );
    let mut verification = Value::Null;
    if !type_readings.is_empty() {
        let mut readings: Vec<&String> = type_readings.iter().collect();
        readings.sort_by(|a, b| js::cmp16(a, b));
        import_warnings.push(format!("{}: {}, the nearest type a Contact has.", field_word("type"), readings.iter().map(|r| r.as_str()).collect::<Vec<_>>().join("; ")));
    }
    let hides_email = unseen_own.contains("email");
    if verify_emails && hides_email {
        import_warnings.push("Email verification was skipped: your Role can't see Contacts' email.".to_owned());
    }
    if verify_emails && !hides_email {
        let contact_ids: Vec<String> = results
            .iter()
            .filter(|r| r.outcome != "rejected")
            .filter_map(|r| r.contact_id.as_ref())
            .collect::<IndexSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let status = if contact_ids.is_empty() { "finished" } else { "pending" };
        db.query(
            "UPDATE contact_imports SET verify_status = $4, verify_contact_ids = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(&id), text(status), Param::array(&contact_ids)],
        )
        .await?;
        if status == "pending" {
            plan_import_verify(&ctx, &id, 0).await?;
        }
        verification = json!({
            "status": status,
            "waiting": null,
            "total": contact_ids.len(),
            "done": 0,
            "deliverable": 0,
            "undeliverable": 0,
            "risky": 0,
            "unknown": 0,
        });
    }
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("status".into(), json!("finished"));
    out.insert("mode".into(), json!(mode));
    out.insert("rows".into(), json!(row_count));
    out.insert("added".into(), counts["added"].clone());
    out.insert("updated".into(), counts["updated"].clone());
    out.insert("rejected".into(), counts["rejected"].clone());
    out.insert("warned".into(), json!(warned));
    out.insert("rejectedFileId".into(), json!(rejected_file_id));
    out.insert("undone".into(), json!(false));
    out.insert("verification".into(), verification);
    if !import_warnings.is_empty() {
        out.insert("warnings".into(), json!(import_warnings));
    }
    Ok(Value::Object(out))
}

const JOB_COLUMNS: &str = "i.id, i.mode, i.status, i.rows, i.added, i.updated, i.rejected, i.warned, i.rejected_file_id";

async fn import_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or("");
    let job = one(
        db,
        &format!(
            "SELECT {JOB_COLUMNS}, i.results, i.created_for,
                i.verify_status, cardinality(i.verify_contact_ids) AS verify_total, i.verify_position, i.verify_waiting, i.verify_counts,
                {IMPORT_UNDONE_SQL} AS undone, (SELECT count(*)::int {OPT_OUTS_WRITTEN_SQL}) AS opt_outs
         FROM contact_imports i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $3"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    let Some(job) = job else { return Err(not_found().into()) };
    if input.get("results").and_then(Value::as_bool) != Some(true) {
        return Ok(Value::Object(job_out(&job, None)));
    }
    let stored = job.value("results").as_array().cloned().unwrap_or_default();
    let contact_ids: Vec<String> = stored.iter().filter_map(|r| r.get("contactId").and_then(Value::as_str)).map(str::to_owned).collect();
    let hidden = unseen_ids(&ctx, &place, &contact_ids).await?;
    let sees_file = !ctx.visibility.only_assigned || job.str("created_for").is_some_and(|by| acting_user(&ctx.tenant).is_some_and(|me| *me == *by));
    let results = reader_reasons(&ctx, &place, stored, sees_file).await?;
    let results = results
        .into_iter()
        .map(|r| {
            let hide = r.get("contactId").and_then(Value::as_str).is_some_and(|c| hidden.contains(c));
            if !hide {
                return r;
            }
            let mut next = r;
            if let Some(map) = next.as_object_mut() {
                map.insert("contactId".into(), Value::Null);
            }
            next
        })
        .collect();
    Ok(Value::Object(job_out(&job, Some(results))))
}

async fn imports_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let status = input.get("status").and_then(Value::as_str).map(str::to_owned);
    let key = input_key("contacts.imports", &json!({ "status": status }));
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let found = rows(
        db,
        &format!(
            "SELECT {JOB_COLUMNS}, '[]'::jsonb AS results, i.file_name, i.created_by_kind, i.created_by_id, i.created_at,
                i.verify_status, cardinality(i.verify_contact_ids) AS verify_total, i.verify_position, i.verify_waiting, i.verify_counts,
                {IMPORT_UNDONE_SQL} AS undone, (SELECT count(*)::int {OPT_OUTS_WRITTEN_SQL}) AS opt_outs
         FROM contact_imports i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND ($3::text IS NULL OR i.status = $3)
         ORDER BY i.created_at DESC, i.id DESC OFFSET $4 LIMIT $5"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), Param::from(status), Param::from(offset), Param::from(limit + 1)],
    )
    .await?;
    let imports: Vec<Value> = found
        .iter()
        .take(limit as usize)
        .map(|job| {
            let mut out = job_out(job, None);
            out.insert("fileName".into(), json!(job.string("file_name")));
            out.insert("createdBy".into(), json!({ "kind": job.string("created_by_kind"), "id": job.string("created_by_id") }));
            out.insert("createdAt".into(), json!(row_iso(job, "created_at")));
            Value::Object(out)
        })
        .collect();
    let cursor = if found.len() as i64 > limit { Value::String(write_cursor(offset + limit, &key)) } else { Value::Null };
    Ok(json!({ "imports": imports, "cursor": cursor }))
}

async fn export_start(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let selection = input.get("selection").cloned().unwrap_or(Value::Null);
    let columns: Vec<String> = input.get("columns").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let filter = selection.get("filter");
    let ids: Option<Vec<String>> = selection.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let env = list_filter_env(db, &place, KIND, &ctx, ListFields { filter, columns: columns.clone(), ..ListFields::default() }).await?;
    check_fields(&env, filter, &[], &[], "selection.filter")?;
    check_operators(&env, filter, "selection.filter")?;
    let unseen = hidden_own(&env.hidden);
    for (i, column) in columns.iter().enumerate() {
        let known = EXPORT_FIELDS.contains(&column.as_str()) || env.defs.iter().any(|d| d.deleted_at.is_none() && &d.key == column);
        if !known || env.hidden.contains(column) || unseen.contains(column) {
            return Err(invalid(format!("columns.{i}"), format!("There is no field \"{column}\".")).into());
        }
    }
    let ask = ctx.not_by_a_person().then(|| ask_hash(&input));
    let asked = match &ask {
        Some(ask) => asked_selection(db, &place, &ctx, "contacts.export.start", ask).await?,
        None => None,
    };
    if let Some(ask) = &ask
        && !ctx.approved
    {
        let chosen = match &asked {
            Some(asked) => asked.clone(),
            None => {
                let options = QueryOptions { filter, ids: ids.clone(), uncounted: true, path: Some("selection.filter".to_owned()), ..QueryOptions::default() };
                query_records(db, &env, &ctx.visibility, &options).await?.ids
            }
        };
        keep_asked_selection(&ctx, &place, "contacts.export.start", &input, ask, &chosen, None);
        return Err(needs_export_approval(chosen.len(), "Contact", "Contacts"));
    }
    let chosen = match (&asked, &ids, filter) {
        (Some(asked), _, _) => Selection::Ids(asked.clone()),
        (None, Some(ids), _) => Selection::Ids(ids.clone()),
        (None, None, Some(filter)) => Selection::Filter(filter),
        (None, None, None) => Selection::Ids(Vec::new()),
    };
    let exported = export_csv(
        db,
        &env,
        ExportCsv {
            columns: columns.clone(),
            selection: chosen,
            standard: EXPORT_FIELDS.iter().map(|s| (*s).to_owned()).collect(),
            dates: vec!["dateOfBirth".into()],
            names: None,
            contact_counts: None,
            keep_ids: true,
        },
    )
    .await?;
    let id = uuidv7();
    let day: String = iso_ms(ctx.now()).chars().take(10).collect();
    let files = deps.files()?;
    let file = add_owned_file(
        db,
        &place,
        files.as_ref(),
        OwnedFile {
            owner_kind: EXPORT_OWNER,
            owner_id: &id,
            name: &format!("contacts-export-{day}.csv"),
            content_type: "text/csv",
            content: &exported.csv,
            created_by: CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() },
        },
    )
    .await?;
    db.query(
        "INSERT INTO contact_exports (sub_account_id, account_id, id, status, count, columns, selection, file_id, created_by_kind, created_by_id, created_for, contact_ids)
         VALUES ($1, $2, $3, 'finished', $4, $5, $6, $7, $8, $9, $10, $11)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            Param::from(exported.count),
            text(stringify(&json!(columns))),
            text(stringify(&selection)),
            text(&file.id),
            text(ctx.tenant.principal.kind.as_str()),
            text(&ctx.tenant.principal.id),
            Param::from(acting_user(&ctx.tenant)),
            Param::array(&exported.ids),
        ],
    )
    .await?;
    ctx.activity.change(ChangeLine::new(
        "contact-export",
        &id,
        None,
        json!({ "count": exported.count, "columns": columns, "selection": selection, "fileId": file.id, "bytes": exported.csv.len() }).as_object().cloned(),
        None,
        1,
    ));
    Ok(json!({ "id": id, "status": "finished", "count": exported.count, "fileId": file.id }))
}

async fn export_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or("");
    let job = one(
        db,
        "SELECT id, status, count, file_id FROM contact_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    let Some(job) = job else { return Err(not_found().into()) };
    Ok(json!({ "id": job.string("id"), "status": job.string("status"), "count": job.i64("count").unwrap_or(0), "fileId": job.str("file_id") }))
}

async fn pages(ctx: &Ctx, tool: &str, input: Value, list: &str) -> Result<Vec<Value>, Error> {
    Ok(seen_pages(ctx, tool, input, list).await?.unwrap_or_default())
}

async fn seen_pages(ctx: &Ctx, tool: &str, input: Value, list: &str) -> Result<Option<Vec<Value>>, Error> {
    let mut out: Option<Vec<Value>> = None;
    let mut cursor: Option<String> = None;
    for _ in 0..1000 {
        let mut asked = input.as_object().cloned().unwrap_or_default();
        if tool != "records.links.list" {
            asked.insert("limit".into(), json!(100));
        }
        if let Some(cursor) = &cursor {
            asked.insert("cursor".into(), json!(cursor));
        }
        let data = match ctx.tools().call(tool, Value::Object(asked)).await?.into_result() {
            Ok(data) => data,
            Err(error) if matches!(error.code, ErrorCode::Forbidden | ErrorCode::NotFound | ErrorCode::ClosedToSurface | ErrorCode::UnknownTool) => break,
            Err(error) => return Err(error.into()),
        };
        out.get_or_insert_default().extend(data.get(list).and_then(Value::as_array).into_iter().flatten().cloned());
        cursor = data.get("cursor").and_then(Value::as_str).map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    Ok(out)
}

async fn messages_of(ctx: &Ctx, contact_id: &str) -> Result<Vec<Value>, Error> {
    let mut conversations = pages(ctx, "conversations.list", json!({ "filter": { "contactId": contact_id } }), "conversations").await?;
    conversations.extend(pages(ctx, "conversations.list", json!({ "filter": { "contactId": contact_id, "status": "spam" } }), "conversations").await?);
    let mut ids: Vec<String> = Vec::new();
    for c in &conversations {
        if let Some(id) = c.get("id").and_then(Value::as_str)
            && !ids.iter().any(|i| i == id)
        {
            ids.push(id.to_owned());
        }
    }
    let mut out = Vec::new();
    for conversation_id in ids {
        out.extend(pages(ctx, "conversations.messages.list", json!({ "conversationId": conversation_id }), "messages").await?);
    }
    out.extend(pages(ctx, "conversations.messages.list", json!({ "contactId": contact_id }), "messages").await?);
    Ok(out)
}

const THEIRS: [(&str, &str, &str, &[&str]); 14] = [
    ("opportunities", "opportunities.list", "opportunities", &["id", "name", "status", "lostReason", "value", "source", "expectedCloseDate", "closedOn", "tags", "fields"]),
    ("links", "records.links.list", "links", &["id", "label", "primary", "other"]),
    ("tasks", "tasks.list", "tasks", &["id", "title", "description", "dueAt", "done", "completedAt", "fields", "createdAt"]),
    (
        "appointments",
        "calendars.bookings.list",
        "bookings",
        &["id", "title", "bookedAs", "status", "start", "end", "timeZone", "seats", "location", "lines", "total", "answers", "source", "createdAt", "cancelledAt"],
    ),
    ("tickets", "tickets.list", "tickets", &["id", "subject", "status", "priority", "tags", "fields", "createdAt", "solvedAt"]),
    (
        "calls",
        "calls.list",
        "calls",
        &["id", "channel", "direction", "from", "to", "status", "startedAt", "answeredAt", "endedAt", "durationSeconds", "outcome", "notes", "recording", "transcription", "source"],
    ),
    ("payments", "payments.transactions.list", "transactions", &["id", "kind", "amount", "method", "status", "invoiceId", "orderId", "subscriptionId", "at", "provider", "source", "refunded", "tip"]),
    ("invoices", "payments.invoices.list", "invoices", &["id", "number", "name", "status", "lines", "subtotal", "tax", "total", "amountPaid", "amountRefunded", "amountDue", "issuedOn", "dueOn", "sentAt", "createdAt"]),
    ("estimates", "payments.estimates.list", "estimates", &["id", "number", "title", "status", "lines", "total", "expiresOn", "declineReason", "createdAt"]),
    ("orders", "payments.orders.list", "orders", &["id", "number", "status", "fulfilment", "lines", "shipping", "tax", "discount", "total", "couponCode", "tracking", "createdAt"]),
    ("subscriptions", "payments.subscriptions.list", "subscriptions", &["id", "productName", "quantity", "status", "unitAmount", "recurring", "currentPeriodEnd", "createdAt"]),
    ("documents", "payments.documents.list", "documents", &["id", "title", "status", "recipients", "expiresOn", "value", "history"]),
    ("submissions", "sites.submissions.of-contact", "submissions", &["id", "form", "status", "answers", "pageUrl", "at"]),
    ("reviews", "reviews.list", "reviews", &["id", "siteLabel", "rating", "body", "author", "leftAt", "reply", "platform"]),
];

fn theirs_asked(part: &str, id: &str, out: &Map<String, Value>) -> Value {
    match part {
        "opportunities" => json!({ "filter": { "field": "contactId", "op": "is", "value": id } }),
        "tasks" => {
            let deals = out.get("opportunities").and_then(Value::as_array).into_iter().flatten().filter_map(|deal| deal["id"].as_str());
            json!({ "filter": { "any": std::iter::once(id).chain(deals).map(|one| json!({ "field": "recordIds", "op": "is", "value": one })).collect::<Vec<_>>() } })
        }
        "links" => json!({ "recordId": id }),
        "appointments" => json!({ "filter": "all", "contactId": id }),
        "tickets" => json!({ "filter": { "status": ["open", "waiting", "solved", "closed"], "contactId": id } }),
        _ => json!({ "contactId": id }),
    }
}

fn theirs_only(item: &Value, keys: &[&str], id: &str) -> Value {
    let mut out: Map<String, Value> = keys.iter().filter_map(|key| Some(((*key).to_owned(), item.get(*key)?.clone()))).collect();
    for (key, keys) in [("recipients", ["role", "status", "declineReason", "as", "email"]), ("history", ["action", "at", "device", "address", "seenSha256"])] {
        if let Some(Value::Array(people)) = out.get_mut(key) {
            people.retain(|one| one["contactId"] == id);
            people.iter_mut().for_each(|one| *one = theirs_only(one, &keys, id));
        }
    }
    if let Some(Value::Object(other)) = out.get_mut("other").filter(|other| other["kind"] == KIND) {
        other.remove("name");
    }
    Value::Object(out)
}

async fn archive_of(db: &Db, place: &Place, id: &str, internal_notes: bool, ctx: &Ctx) -> Result<Map<String, Value>, Error> {
    let contact = read_contacts(db, place, &[id.to_owned()], &ctx.visibility, &[], None).await?.into_iter().next();
    let attached = attachments_of(db, place, id, AttachmentsOptions::default()).await?;
    let sees_notes = internal_notes && may_do(ctx, place, "notes", RoleAction::View).await?;
    let note_ids: Vec<String> = if sees_notes { attached.notes.clone() } else { Vec::new() };
    let hidden = hidden_files(ctx, place, &attached.files).await?;
    let notes = rows(
        db,
        "SELECT id, body, created_at FROM record_notes WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY created_at",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&note_ids)],
    )
    .await?;
    let files = rows(
        db,
        "SELECT id, name, content_type, size, created_at FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND (note_id IS NULL OR $4) ORDER BY created_at",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&attached.files), Param::from(sees_notes)],
    )
    .await?;
    let activity = rows(
        db,
        "SELECT e.id, e.at, e.action, e.principal_kind, e.principal_id, l.before, l.after FROM activity_log_lines l
     JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
     WHERE l.account_id = $1 AND l.sub_account_id = $2 AND l.record_id = $3 ORDER BY e.at",
        &[text(&place.account_id), text(&place.sub_account_id), text(id)],
    )
    .await?;
    let tags = contact.as_ref().and_then(|c| c.get("tags")).cloned().unwrap_or_else(|| json!([]));
    let mut out = Map::new();
    out.insert("exportedAt".into(), json!(iso_ms(ctx.now())));
    if let Some(contact) = contact {
        out.insert("contact".into(), contact);
    }
    out.insert("tags".into(), tags);
    let mut unseen: Vec<&str> = Vec::new();
    if sees_notes {
        out.insert("notes".into(), Value::Array(notes.iter().map(|n| json!({ "id": n.string("id"), "body": n.value("body"), "createdAt": row_iso(n, "created_at") })).collect()));
    } else if internal_notes {
        unseen.push("notes");
    }
    out.insert(
        "files".into(),
        Value::Array(
            files
                .iter()
                .filter(|f| !hidden.contains(&f.string("id")))
                .map(|f| {
                    json!({
                        "id": f.string("id"),
                        "name": f.value("name"),
                        "contentType": f.value("content_type"),
                        "size": f.i64("size").unwrap_or(0),
                        "createdAt": row_iso(f, "created_at"),
                    })
                })
                .collect(),
        ),
    );
    out.insert(
        "activity".into(),
        Value::Array(
            activity
                .iter()
                .map(|a| {
                    json!({
                        "id": a.string("id"),
                        "at": row_iso(a, "at"),
                        "action": a.value("action"),
                        "principal": { "kind": a.value("principal_kind"), "id": a.value("principal_id") },
                        "before": a.value("before"),
                        "after": a.value("after"),
                    })
                })
                .collect(),
        ),
    );
    let mut messages = messages_of(ctx, id).await?;
    messages.retain(|m| internal_notes || m["direction"] != "internal");
    if !internal_notes {
        for call in messages.iter_mut().filter_map(|m| m["call"].as_object_mut()) {
            call.remove("notes");
        }
    }
    out.insert("messages".into(), Value::Array(messages));
    out.insert("consent".into(), Value::Array(pages(ctx, "consent.list", json!({ "contactId": id }), "entries").await?));
    for (part, tool, list, keys) in THEIRS {
        match seen_pages(ctx, tool, theirs_asked(part, id, &out), list).await? {
            Some(items) => {
                let keys: Vec<&str> = keys.iter().copied().filter(|key| internal_notes || *key != "notes").collect();
                out.insert(part.into(), items.iter().map(|item| theirs_only(item, &keys, id)).collect());
            }
            None => unseen.push(part),
        }
    }
    if !unseen.is_empty() {
        out.insert("notIncluded".into(), json!({ "parts": unseen, "why": "The person who made this export may not see them here." }));
    }
    Ok(out)
}

async fn export_data(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record = visible_contact(&ctx, &place, input["id"].as_str().unwrap_or(""), false, false).await?.record;
    let defs = load_fields(db, &place, Some(KIND), madops_base::record::LoadFields::default()).await?;
    if !hidden_keys(&defs, &ctx.visibility).is_empty() || !ctx.visibility.hidden_fields.is_empty() {
        return Err(forbidden("Your Role hides some Contact fields, so the export would be incomplete; ask someone whose Role sees every field.", None).into());
    }
    let archive = archive_of(db, &place, &record.id, input["internalNotes"] == true, &ctx).await?;
    let parts: Vec<String> = archive.keys().filter(|key| *key != "notIncluded").cloned().collect();
    let export_id = uuidv7();
    let day: String = iso_ms(ctx.now()).chars().take(10).collect();
    let content = stringify_pretty(&Value::Object(archive));
    let files = deps.files()?;
    let file = add_owned_file(
        db,
        &place,
        files.as_ref(),
        OwnedFile {
            owner_kind: DATA_EXPORT_OWNER,
            owner_id: &export_id,
            name: &format!("data-export-{day}.json"),
            content_type: "application/json",
            content: content.as_bytes(),
            created_by: CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() },
        },
    )
    .await?;
    db.query(
        "INSERT INTO contact_data_exports (sub_account_id, account_id, id, contact_id, file_id, created_by_kind, created_by_id, created_for)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&export_id),
            text(&record.id),
            text(&file.id),
            text(ctx.tenant.principal.kind.as_str()),
            text(&ctx.tenant.principal.id),
            Param::from(acting_user(&ctx.tenant)),
        ],
    )
    .await?;
    ctx.activity.change(ChangeLine::new("contact-data-export", &record.id, None, json!({ "fileId": file.id, "parts": parts }).as_object().cloned(), None, record.version));
    Ok(json!({ "fileId": file.id }))
}

fn import_estimate(input: &Value, price: Option<&madops_base::tool::GuidePrice>) -> CostEstimate {
    import_verify_estimate(input, price)
}

fn import_input(of: fn(z::Schema) -> z::Schema) -> z::Schema {
    z::object([
        ("fileName", z::string().min(1).max(255)),
        ("contentBase64", z::string().max(140_000_000)),
        (
            "mapping",
            of(z::record(z::string(), z::union(vec![z::string(), z::object([("newField", z::object([("name", z::string()), ("type", z::string())]))]),
                z::object([("stop", z::enumeration(&TARGETS.map(|(name, ..)| name))), ("answers", z::array(z::string()).max(100_000).optional()), ("agreed", z::array(z::string()).max(100_000).optional())]), z::null()]))),
        ),
        ("tags", of(z::array(z::string())).default(json!([]))),
        ("mode", z::enumeration(&["add", "update", "add-update"]).default("add")),
        ("dateOrder", DATE_ORDER.clone()),
        ("visitsUntil", z::bounded_local_date().optional().describe("The last day of the visits left (visits.left) for which neither the row (visits.until) nor an Offer with the pack's name says one.")),
        (
            "samePerson",
            of(z::array(z::number().int())).optional().describe("Rows (1 is the first under the header) that update the Contact who has their phone or email, whatever the name; contacts.import.check names them."),
        ),
    ])
}

pub fn io_tools(deps: &Arc<Deps>) -> Vec<Tool> {
    let starting = deps.clone();
    let import_start = record_tool(Tool {
        name: "contacts.import.start",
        title: "Import Contacts from a CSV file",
        description: "Imports a CSV file: each column mapped to a standard field, a whole name (fullName: split into first and last name), a second phone (otherPhone), a phone's type such as Mobile (phoneLabel, otherPhoneLabel: its label), a part of the address (address.street, address.postalCode, address.region, address.country, a name or code; its city is the city column), the row's own tags (tags, split by commas or semicolons), the visits left on a class pack bought elsewhere (visits.left, with the pack's name in visits.pack and their last day in visits.until; whoever has or had visits here gets none), whom not to contact (dnd) or a custom field key (null skips it), tags added to every Contact, and a mode: add new Contacts only, update existing ones only, or both. Choices are read without regard to case or spacing, and type takes the words CRMs use (HubSpot's lifecycle stages: Subscriber, Lead, MQL and SQL are leads). A date is read in the order dateOrder names, else as the Sub-account's country writes dates (day or month first; YYYY-MM-DD always). A cell a row's optional field cannot take leaves that field out with a warning in the row's result, naming the field in words, and the row is imported (warned counts such rows); a column mapped to a field your Role hides is skipped, and another CRM's word for a type is read as the nearest one, each with a warning in this call's answer. Rows match existing Contacts, or one an earlier row of the file adds, by email, then phone, in the Sub-account's matching order; a phone alone never matches a Contact with a clearly different name (J Smith and John Smith are one person), so such a row adds its own Contact, with a warning naming who has the phone, or is rejected where the Sub-account does not allow duplicates; an email or phone another Contact already has is left out of the Contact a row updates, with a warning; empty cells never blank stored values, and a row matching two different Contacts is rejected. Every row gets a result. A column that says who may not be contacted, or who may, is mapped to dnd (every Channel), dnd.email, dnd.sms or dnd.calls: those people get Do Not Disturb and an opt-out in Consent for each address. A Contact the import adds takes over the Do Not Disturb of every Contact that already has its email or phone. Undoing the import takes back the opt-outs it wrote (optOuts in contacts.import.get says how many) and leaves every other stop. Its answers are read by its heading, and one that is neither a yes nor a no counts as opted out (contacts.import.answers says which mean no); { stop: \"dnd.email\", answers: [\"no\"] } names those that mean no, which a column that asks who may be contacted needs. { stop: \"dnd\", agreed: [\"yes\"] } names instead those that mean the person agreed to be messaged: everybody else in the file is stopped, also where the cell is empty (name \"\" to count that as agreed too; agreed: [] stops everybody). A title above the column names is skipped. Give the User's file as it is and map its columns; never import it one Contact at a time. The import is one Activity log entry, undone in one step.",
        input: import_input(|schema| schema).extend([
            (
                "messageAnyway",
                z::array(z::string()).optional().describe(
                    "Columns that say who may not be contacted and that a person chose to leave out: those who said no there can still be sent messages. Without it such a column that is not mapped to a stop is refused, by name, before anything is imported.",
                ),
            ),
            (
                "verifyEmails",
                z::boolean().optional().describe(
                    "After the import, check the primary email of each Contact it added or updated (contacts.emails.verify's check), charged per address to the Wallet; contacts.import.get shows the counts. Only where contacts.settings.get says emailVerification is available.",
                ),
            ),
        ]),
        output: import_job().extend([("warnings", z::array(z::string()).optional())]),
        tables: vec!["contact_imports", "records", "contacts", "contact_values", "record_state", "record_tags", "tags", "custom_field_index"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "contacts", action: RoleAction::Create },
        needs: vec![
            ToolNeed {
                action: RoleAction::Edit,
                module: None,
                for_: "updating existing Contacts",
                when: Some(Arc::new(|input: &Value| input.get("mode").and_then(Value::as_str) != Some("add") || input["samePerson"].as_array().is_some_and(|rows| !rows.is_empty()))),
            },
            ToolNeed {
                action: RoleAction::Edit,
                module: Some("memberships"),
                for_: "adding the visits people have left",
                when: Some(Arc::new(|input: &Value| input["mapping"].as_object().is_some_and(|m| m.values().any(|to| to == "visits.left")))),
            },
        ],
        undo: UndoRule::by_leaving(UNDO_TOOL, vec!["consent-entry"]),
        includes: vec![PLAN_ROOM_CHECK, CHECK_SETTINGS_TOOL, OPT_OUTS_IMPORT, ADD_VISITS],
        spends: Some(Spends { estimate: Arc::new(import_estimate), reserve: None, when_refused: None, named: None }),
        examples: vec![json!({
            "fileName": "contacts.csv",
            "contentBase64": "Zmlyc3ROYW1lLGVtYWlsCkFkYSxhZGEuaW1wb3J0QGV4YW1wbGUuY29tCg==",
            "mapping": { "firstName": "firstName", "email": "email" },
        })],
        handler: handler(move |input, ctx| import_run(starting.clone(), input, ctx, false)),
        ..Tool::default()
    });

    let checking = deps.clone();
    let import_check = record_tool(Tool {
        name: "contacts.import.check",
        title: "Check a Contact import before it starts",
        description: "Reads the file as contacts.import.start would and changes nothing. known: the rows that would add a new Contact although an existing one has their phone or email, and those in samePerson (give the rows that are that same person to contacts.import.start as samePerson). workflows: each published workflow the import starts that sends messages, with the most people it can text or email. visitsUntil: true when rows have visits left whose last day neither the file nor an Offer with their pack's name says: ask for the last day of those and give it as visitsUntil. optOuts: the columns this mapping leaves out although they say who may not be contacted, each with its answers that mean no, how many rows give them, and the stop to map it to; contacts.import.start refuses them until they are mapped or named in messageAnyway.",
        input: import_input(json_param),
        output: z::object([
            ("known", z::array(z::object([("row", z::number().int()), ("name", z::string()), ("by", z::enumeration(&["phone", "email"])), ("contactId", ID.clone()), ("contactName", z::string())]))),
            ("workflows", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("people", z::number().int())]))),
            ("visitsUntil", z::boolean()),
            (
                "optOuts",
                z::array(z::object([("column", z::string()), ("stop", z::enumeration(&TARGETS.map(|(name, ..)| name))), ("answers", z::array(z::string())), ("rows", z::number().int())])),
            ),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::Create },
        includes: vec!["workflows.starts.check", CHECK_VISITS],
        examples: vec![json!({
            "fileName": "contacts.csv",
            "contentBase64": "Zmlyc3ROYW1lLGVtYWlsCkFkYSxhZGEuaW1wb3J0QGV4YW1wbGUuY29tCg==",
            "mapping": { "firstName": "firstName", "email": "email" },
        })],
        handler: handler(move |input, ctx| import_run(checking.clone(), input, ctx, true)),
        ..Tool::default()
    });

    let import_get = record_tool(Tool {
        name: "contacts.import.get",
        title: "Read a Contact import's progress",
        description: "An import's status and counts; with results, a result per row (added, updated or rejected, with the reason), naming the Contact only where your Role shows them.",
        input: z::object([("id", ID.clone()), ("results", z::boolean().optional())]),
        output: import_job(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID, "results": true })],
        handler: handler(import_get),
        ..Tool::default()
    });

    let import_list = record_tool(Tool {
        name: "contacts.imports.list",
        title: "List the imports",
        description: "The Sub-account's import history, newest first: each import's file, status, counts (rows, added, updated, rejected), whether it was undone, who ran it and when; with status, only those queued, running or finished. contacts.import.get reads one with its rows.",
        input: z::object([
            ("status", z::enumeration(&["queued", "running", "finished"]).optional()),
            ("cursor", z::string().optional()),
            ("limit", z::coerce_number().int().min(1).max(200).optional()),
        ]),
        output: z::object([("imports", z::array(import_listed())), ("cursor", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({}), json!({ "status": "finished", "limit": 10 })],
        handler: handler(imports_list),
        ..Tool::default()
    });

    let exporting = deps.clone();
    let export_start = record_tool(Tool {
        name: "contacts.export.start",
        title: "Export Contacts to a CSV file",
        description: "Exports the chosen or filtered Contacts with the chosen columns to a CSV file. It leaves out Contacts you may not see and fields your Role hides, and is logged as a bulk export with its count and filter. For agents, every bulk export needs a person's approval.",
        input: z::object([
            ("selection", z::union(vec![z::object([("ids", z::array(ID.clone()).max(100_000))]), z::object([("filter", FILTER.clone())])])),
            ("columns", z::array(z::string()).min(1).max(200)),
        ]),
        output: export_job(),
        tables: vec!["contact_exports", "asked_selections"],
        action_class: ActionClass::Irreversible,
        permission: Permission { module: "contacts", action: RoleAction::Export },
        sensitive: Some(Sensitivity { kind: SensitiveKind::BulkExport, applies_to: Some(Arc::new(|_: &Value| false)), agents_only: false, agents_at_run_time: true }),
        examples: vec![json!({ "selection": { "filter": { "field": "type", "op": "is", "value": "customer" } }, "columns": ["firstName", "email"] })],
        handler: handler(move |input, ctx| export_start(exporting.clone(), input, ctx)),
        ..Tool::default()
    });

    let export_get = record_tool(Tool {
        name: "contacts.export.get",
        title: "Read a Contact export's progress",
        description: "Use this to follow a Contact export contacts.export.start began (its id): queued, running or finished, how many Contacts it holds, and once finished its CSV file's id, which records.files.link opens.",
        input: z::object([("id", ID.clone())]),
        output: export_job(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(export_get),
        ..Tool::default()
    });

    let data_exporting = deps.clone();
    let export_data = record_tool(Tool {
        name: "contacts.export-data",
        title: "Export one Contact's data",
        description: "For an access request: one archive of everything held about a Contact (fields, tags, files, messages on every Channel, consent history, the Activity log entries about them, and their Opportunities, links, Tasks, appointments, tickets, calls, payments, invoices, estimates, orders, subscriptions, documents, form answers and reviews; with internalNotes also what the team wrote for itself: notes, comments in conversations and notes on calls; notIncluded names the parts the exporter may not see), opened through records.files.link by whoever made it. Only Roles that see every Contact field may run it, so the export is complete; messages are those the exporter may see (another User's private mailbox stays theirs).",
        input: z::object([("id", ID.clone()), ("internalNotes", z::boolean().default(false))]),
        output: z::object([("fileId", ID.clone())]),
        tables: vec!["owned_files", "record_file_blobs", "contact_data_exports"],
        action_class: ActionClass::Irreversible,
        permission: Permission { module: "contacts", action: RoleAction::Export },
        examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "internalNotes": true })],
        handler: handler(move |input, ctx| export_data(data_exporting.clone(), input, ctx)),
        ..Tool::default()
    });

    vec![import_start, import_check, import_get, import_list, export_start, export_get, export_data]
}

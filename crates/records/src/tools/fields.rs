// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexSet;
use madops_base::js::{js_keys, truthy};
use madops_base::json::{JsonObject, iso_ms, same_value, str_of};
use madops_base::record::{
    AGENT_BULK_LIMIT, CUSTOM_FIELD, CellReader, DATE_ORDER, DEFAULT_FOLDER_NAME, EXAMPLE_ID, FIELD_CONDITION, FIELD_FOLDER, FIELD_RECORD_KIND, FIELD_TYPE, FORMULA, FieldDef, FolderRow, ID, LoadFields, Place, StoredFields, USED_BY_READS, changed,
    configuration, db_of, default_folder_id, ensure_default_folder, field_out, field_snapshot, filter_fields, folder_snapshot, index_type_of, invalid, json_object, list_param, load_field, load_fields,
    load_folders, not_found, one, place_of, record_tool, reindex, reindex_field, resolve_kind, row_iso, row_version, rows, slug, standard_fields, text,
};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, TakesAway, Tool, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::types::Records;

const SETTINGS: Permission = Permission { module: "contacts", action: RoleAction::ManageSettings };
const VIEW: Permission = Permission { module: "contacts", action: RoleAction::View };

const LAST_POSITION: i64 = 2_147_483_647;

fn position() -> z::Schema {
    z::number().int().min(0).max(2_147_483_646_i64)
}

const FOLDER_COLUMNS: &str = "id, kind, name, position, is_default, deleted_at, version";

fn to_folder(row: &Row) -> FolderRow {
    FolderRow {
        id: row.string("id"),
        kind: row.string("kind"),
        name: row.string("name"),
        position: row.i64("position").unwrap_or(0),
        is_default: row.bool("is_default").unwrap_or(false),
        deleted_at: row_iso(row, "deleted_at"),
        version: row_version(row, "version"),
    }
}

pub fn folder_out(f: &FolderRow) -> Value {
    json!({ "id": f.id, "kind": f.kind, "name": f.name, "position": f.position, "isDefault": f.is_default })
}

pub async fn load_folder(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<FolderRow>, Error> {
    let row = one(
        db,
        &format!("SELECT {FOLDER_COLUMNS} FROM field_folders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" }),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.as_ref().map(to_folder))
}

async fn folders_of(db: &Db, place: &Place, kind: &str) -> Result<Vec<FolderRow>, Error> {
    let mut found = load_folders(db, place, kind, false).await?;
    if !found.iter().any(|f| f.is_default) {
        found.insert(
            0,
            FolderRow { id: default_folder_id(place, kind), kind: kind.to_owned(), name: DEFAULT_FOLDER_NAME.to_owned(), position: 0, is_default: true, deleted_at: None, version: 0 },
        );
    }
    Ok(found)
}

fn log_folder(ctx: &Ctx, before: Option<&FolderRow>, after: &FolderRow) {
    let was = before.map(|b| (folder_snapshot(b), b.version));
    changed(ctx, "field-folder", &after.id, was.as_ref().map(|(v, n)| (v, *n)), (&folder_snapshot(after), after.version));
}

fn log_field(ctx: &Ctx, before: Option<&FieldDef>, after: &FieldDef) {
    let was = before.map(|b| (field_snapshot(b), b.version));
    changed(ctx, "custom-field", &after.id, was.as_ref().map(|(v, n)| (v, *n)), (&field_snapshot(after), after.version));
}

fn plain(value: Option<&Value>) -> Param {
    value.map_or(Param::Null, Param::from_value)
}

fn stringified(value: Option<&Value>) -> Param {
    value.map_or(Param::Null, Param::json)
}

fn stringified_unless_null(value: Option<&Value>) -> Param {
    match value {
        None | Some(Value::Null) => Param::Null,
        Some(v) => Param::json(v),
    }
}

fn next_of(def: &FieldDef) -> Map<String, Value> {
    match field_snapshot(def) {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

async fn rename_options(db: &Db, place: &Place, before: &FieldDef, next: &Map<String, Value>) -> Result<JsonObject, Error> {
    let options = strings(next.get("options")).unwrap_or_default();
    let now = |name: &str| options.iter().any(|o| o == name);
    let put_back = before.former_options.iter().filter_map(|(old, was)| Some((was.as_str()?, old))).filter(|(was, old)| now(old) && !now(was) && before.options.iter().any(|o| o == was));
    let mut renamed: JsonObject = put_back.map(|(was, old)| (was.to_owned(), json!(old))).collect();
    renamed.extend(json_object(next.get("renamedOptions").unwrap_or(&Value::Null)));
    let mut former: JsonObject = before.former_options.iter().map(|(old, was)| (old.clone(), was.as_str().and_then(|name| renamed.get(name)).unwrap_or(was).clone())).collect();
    former.extend(renamed.clone());
    former.retain(|old, _| !now(old));
    if renamed.is_empty() {
        return Ok(former);
    }
    db.query(
        "UPDATE field_definitions SET condition = jsonb_set(condition, '{value}', to_jsonb($4::jsonb ->> (condition ->> 'value')))
         WHERE sub_account_id = $1 AND account_id = $2 AND condition ->> 'fieldId' = $3 AND $4::jsonb ? (condition ->> 'value')",
        &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), Param::json(&Value::Object(renamed.clone()))],
    )
    .await?;
    reword(db, place, before, renamed).await?;
    Ok(former)
}

async fn reword(db: &Db, place: &Place, field: &FieldDef, words: JsonObject) -> Result<(), Error> {
    let held = rows(
        db,
        "UPDATE record_state s SET fields = jsonb_set(s.fields, ARRAY[$3::text], CASE jsonb_typeof(s.fields -> $3::text)
           WHEN 'array' THEN (SELECT jsonb_agg(x.v ORDER BY x.n) FROM (
             SELECT coalesce($4::jsonb ->> e.v, e.v) AS v, min(e.n) AS n FROM jsonb_array_elements_text(s.fields -> $3::text) WITH ORDINALITY AS e(v, n) GROUP BY 1) x)
           ELSE to_jsonb(coalesce($4::jsonb ->> (s.fields ->> $3::text), s.fields ->> $3::text)) END)
         WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.kind = $5 AND s.fields -> $3::text ?| ARRAY(SELECT jsonb_object_keys($4::jsonb)) RETURNING s.record_id, s.fields",
        &[text(&place.sub_account_id), text(&place.account_id), text(&field.id), Param::json(&Value::Object(words)), text(&field.kind)],
    )
    .await?;
    let defs: Vec<FieldDef> = load_fields(db, place, Some(&field.kind), LoadFields::default()).await?;
    let held: Vec<StoredFields> = held.iter().map(|r| StoredFields { id: r.string("record_id"), fields: json_object(&r.value("fields")) }).collect();
    for chunk in held.chunks(1000) {
        reindex(db, place, &field.kind, chunk, &defs).await?;
    }
    Ok(())
}

async fn texts_to_dates(db: &Db, place: &Place, field: &FieldDef, order: Option<&Value>) -> Result<(), Error> {
    let held = rows(
        db,
        "SELECT s.fields ->> $4 AS value, bool_or(r.deleted_at IS NULL) AS live FROM record_state s JOIN records r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id
     WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.kind = $3 AND s.fields ? $4 GROUP BY 1 ORDER BY 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&field.kind), text(&field.id)],
    )
    .await?;
    let reader = CellReader::load(db, place, order).await?;
    let mut dates = JsonObject::new();
    for row in &held {
        let value = row.string("value");
        match reader.date(&value) {
            Ok(date) => drop(dates.insert(value, Value::String(date))),
            Err(reason) if row.bool("live") == Some(true) => {
                return Err(invalid("type", format!("{} cannot become a date field: \"{}\" is {reason}. Correct it first.", field.name, value.chars().take(60).collect::<String>())).into());
            }
            Err(_) => {}
        }
    }
    reword(db, place, field, dates).await
}

pub async fn write_field(db: &Db, place: &Place, before: &FieldDef, next: &Map<String, Value>) -> Result<FieldDef, Error> {
    let former = rename_options(db, place, before, next).await?;
    let next_type = next.get("type").and_then(Value::as_str).unwrap_or("");
    if index_type_of(&before.type_) != index_type_of(next_type) {
        db.query("DELETE FROM custom_field_index WHERE sub_account_id = $1 AND account_id = $2 AND field_id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&before.id)])
            .await?;
        db.query(
            "UPDATE custom_fields SET index_type = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), text(index_type_of(next_type))],
        )
        .await?;
    }
    db.query(
        "UPDATE field_definitions SET name = $4, type = $5, folder_id = $6, required = $7, options = $8::jsonb, formula = $9::jsonb,
       condition = $10::jsonb, deleted_at = $11, option_images = $12::jsonb, former_options = $13::jsonb, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&before.id),
            plain(next.get("name")),
            plain(next.get("type")),
            plain(next.get("folderId")),
            plain(next.get("required")),
            stringified(next.get("options")),
            stringified_unless_null(next.get("formula")),
            stringified_unless_null(next.get("condition")),
            plain(next.get("deletedAt")),
            stringified(next.get("optionImages")),
            Param::json(&Value::Object(former)),
        ],
    )
    .await?;
    let after = load_field(db, place, &before.id, false).await?.ok_or_else(|| Error::other("a field went missing while it was written"))?;
    if after.type_ == "calculated" || before.type_ == "calculated" || index_type_of(&before.type_) != index_type_of(&after.type_) || before.deleted_at != after.deleted_at {
        let defs = load_fields(db, place, Some(&after.kind), LoadFields::default()).await?;
        reindex_field(db, place, &after.kind, &defs).await?;
    }
    Ok(after)
}

const NUMERIC: [&str; 3] = ["number", "money", "calculated"];

fn inputs_of(def: &FieldDef) -> Vec<String> {
    def.formula_ids()
}

fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    items.into_iter().collect::<IndexSet<_>>().into_iter().collect()
}

struct Own<'a> {
    id: &'a str,
    name: &'a str,
    kind: &'a str,
}

fn by_id(defs: &[FieldDef]) -> HashMap<&str, &FieldDef> {
    defs.iter().map(|d| (d.id.as_str(), d)).collect()
}

fn check_formula(defs: &[FieldDef], own: &Own<'_>, formula: &Value) -> Result<(), ToolError> {
    let by_id = by_id(defs);
    let days = formula.get("op").and_then(Value::as_str) == Some("days-between");
    let Some(ids) = formula.get("fieldIds").and_then(Value::as_array) else { return Err(ToolError::new(ErrorCode::Internal, "formula.fieldIds is not a list")) };
    let ids: Vec<String> = ids.iter().map(|v| v.as_str().unwrap_or("").to_owned()).collect();
    for (i, id) in ids.iter().enumerate() {
        let Some(input) = by_id.get(id.as_str()).filter(|d| d.kind == own.kind) else {
            return Err(invalid(format!("formula.fieldIds.{i}"), "There is no such field of this kind."));
        };
        let wanted = if days { input.type_ == "date" } else { NUMERIC.contains(&input.type_.as_str()) };
        if !wanted {
            return Err(invalid(format!("formula.fieldIds.{i}"), format!("{} is not a {} field.", input.name, if days { "date" } else { "number or money" })));
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut stack: Vec<(String, Vec<String>, usize)> = vec![(own.name.to_owned(), ids, 0)];
    while let Some(step) = stack.last_mut() {
        let at = step.2;
        step.2 += 1;
        let Some(id) = step.1.get(at).cloned() else {
            stack.pop();
            continue;
        };
        if id == own.id {
            let names: Vec<String> = stack.iter().skip(1).map(|item| item.0.clone()).collect();
            let one = names.len() == 1;
            return Err(invalid(
                "formula",
                format!(
                    "{} already use{} {}, so {} cannot be calculated from {}: that would loop.",
                    unique(names).join(" and "),
                    if one { "s" } else { "" },
                    own.name,
                    own.name,
                    if one { "it" } else { "them" }
                ),
            ));
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(def) = by_id.get(id.as_str()) {
            stack.push((def.name.clone(), inputs_of(def), 0));
        }
    }
    Ok(())
}

fn check_condition(defs: &[FieldDef], own: &Own<'_>, condition: &Value) -> Result<(), ToolError> {
    let by_id = by_id(defs);
    let on = condition.get("fieldId").and_then(Value::as_str).and_then(|id| by_id.get(id)).copied();
    let Some(on) = on.filter(|on| on.kind == own.kind && on.id != own.id) else {
        return Err(invalid("condition.fieldId", "There is no other field of this kind with that id."));
    };
    let mut seen: HashSet<&str> = HashSet::new();
    let mut at = Some(on);
    while let Some(def) = at {
        if def.condition.is_none() || !seen.insert(def.id.as_str()) {
            break;
        }
        let next_id = def.condition_field_id();
        if next_id == Some(own.id) {
            return Err(invalid("condition", format!("{} already shows depending on {}, so {} cannot show depending on {}: that is a circle.", on.name, own.name, own.name, on.name)));
        }
        at = next_id.and_then(|id| by_id.get(id)).copied();
    }
    Ok(())
}

fn check_options(type_: &str, options: Option<&[String]>) -> Result<Vec<String>, ToolError> {
    let clean = unique(options.unwrap_or(&[]).iter().map(|o| js::trim(o).to_owned()).filter(|o| !o.is_empty()));
    if (type_ == "single-choice" || type_ == "multiple-choice") && clean.is_empty() {
        return Err(invalid("options", "A choice field needs at least one option."));
    }
    Ok(clean)
}

const MEDIA_READ: &str = "media.files.get";
const CHOICE: [&str; 2] = ["single-choice", "multiple-choice"];

async fn check_option_images(ctx: &Ctx, type_: &str, options: &[String], current: &Value, wanted: Option<&Map<String, Value>>) -> Result<Value, Error> {
    let mut out = Map::new();
    if !CHOICE.contains(&type_) {
        if wanted.is_some_and(|w| !w.is_empty()) {
            return Err(invalid("optionImages", "Only a single-choice or multiple-choice field has options to show pictures for.").into());
        }
        return Ok(Value::Object(out));
    }
    let none = Map::new();
    let current = current.as_object().unwrap_or(&none);
    let Some(wanted) = wanted else {
        for option in options {
            if let Some(image) = current.get(option).filter(|i| truthy(i)) {
                out.insert(option.clone(), image.clone());
            }
        }
        return Ok(Value::Object(out));
    };
    for text_key in js_keys(wanted) {
        let file_id = wanted.get(text_key).cloned().unwrap_or(Value::Null);
        let asked = js::to_lower(js::trim(text_key));
        let Some(option) = options.iter().find(|o| js::to_lower(o) == asked) else {
            return Err(invalid(format!("optionImages.{text_key}"), format!("\"{text_key}\" is not one of its options: {}.", options.join(", "))).into());
        };
        if let Some(had) = js_keys(current).into_iter().filter_map(|k| current.get(k)).find(|image| image.get("fileId") == Some(&file_id)) {
            out.insert(option.clone(), had.clone());
            continue;
        }
        let file = match ctx.tools().call(MEDIA_READ, json!({ "id": file_id })).await?.into_result() {
            Ok(file) => file,
            Err(error) => {
                let message = if error.code == ErrorCode::NotFound { "That file is not in the media library (it may have been deleted).".to_owned() } else { error.message };
                return Err(invalid(format!("optionImages.{text_key}"), message).into());
            }
        };
        let name = file.get("name").and_then(Value::as_str).unwrap_or("undefined");
        if file.get("deletedAt") != Some(&Value::Null) {
            return Err(invalid(format!("optionImages.{text_key}"), format!("{name} is in the media library's trash; restore it or pick another image.")).into());
        }
        if file.get("kind").and_then(Value::as_str) != Some("image") {
            return Err(invalid(format!("optionImages.{text_key}"), format!("{name} is not an image.")).into());
        }
        let mut image = Map::new();
        image.insert("fileId".into(), file_id);
        if let Some(url) = file.get("publicUrl") {
            image.insert("url".into(), url.clone());
        }
        out.insert(option.clone(), Value::Object(image));
    }
    Ok(Value::Object(out))
}

async fn holds_values(db: &Db, place: &Place, def: &FieldDef) -> Result<i64, Error> {
    let row = one(
        db,
        "SELECT count(*) AS n FROM record_state s JOIN records r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id
     WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.kind = $3 AND s.fields ? $4 AND r.deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(&def.kind), text(&def.id)],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("n")).unwrap_or(0))
}

async fn live_folder(db: &Db, place: &Place, kind: &str, id: Option<&str>, path: &str) -> Result<String, Error> {
    let Some(id) = id.filter(|id| *id != default_folder_id(place, kind)) else { return ensure_default_folder(db, place, kind).await };
    match load_folder(db, place, id, false).await? {
        Some(folder) if folder.deleted_at.is_none() && folder.kind == kind => Ok(folder.id),
        _ => Err(invalid(path, "There is no such folder for this kind.").into()),
    }
}

async fn names_its_kind(db: &Db, place: &Place, def: &FieldDef) -> Result<bool, Error> {
    Ok(resolve_kind(db, place, &def.kind).await?.name_field_id.as_deref() == Some(def.id.as_str()))
}

async fn kind_word(db: &Db, place: &Place, kind: &str) -> Result<String, Error> {
    Ok(resolve_kind(db, place, kind).await?.word.clone())
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value.and_then(Value::as_array).map(|items| items.iter().map(|v| v.as_str().unwrap_or("").to_owned()).collect())
}

fn int_of(input: &Value, key: &str) -> Option<i64> {
    input.get(key).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
}

static LETTER_OR_DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]").expect("a fixed pattern"));

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = new_id();
    let name = str_of(&input, "name").unwrap_or("").to_owned();
    let kind = str_of(&input, "kind").unwrap_or("contact").to_owned();
    let type_ = str_of(&input, "type").unwrap_or("").to_owned();
    let named = slug(&name);
    if named.is_empty() && !LETTER_OR_DIGIT.is_match(&name) {
        return Err(invalid("name", "A field name needs letters or digits.").into());
    }
    let key = if named.is_empty() {
        let bare = id.replace('-', "");
        format!("field-{}", &bare[bare.len().saturating_sub(12)..])
    } else {
        named
    };
    if standard_fields(&kind).iter().any(|f| js::to_lower(f) == key) {
        return Err(invalid("name", format!("\"{name}\" is the name of a standard field of {}. Choose another name.", if kind == "contact" { "contacts" } else { "this kind" })).into());
    }
    let defs = load_fields(db, &place, Some(&kind), LoadFields::default()).await?;
    let lowered = js::to_lower(&name);
    if let Some(clash) = defs.iter().find(|d| d.key == key || js::to_lower(&d.name) == lowered) {
        return Err(invalid("name", format!("A field named \"{}\" already exists.", clash.name)).into());
    }
    let options = check_options(&type_, strings(input.get("options")).as_deref())?;
    let option_images = check_option_images(&ctx, &type_, &options, &json!({}), input.get("optionImages").and_then(Value::as_object)).await?;
    let own = Own { id: &id, name: &name, kind: &kind };
    let given_formula = input.get("formula").filter(|f| truthy(f));
    if type_ == "calculated" && given_formula.is_none() {
        return Err(invalid("formula", "A calculated field needs a formula.").into());
    }
    let formula = if type_ == "calculated" { given_formula.cloned() } else { None };
    if let Some(formula) = &formula {
        check_formula(&defs, &own, formula)?;
    }
    let condition = input.get("condition").filter(|c| truthy(c)).cloned();
    if let Some(condition) = &condition {
        check_condition(&defs, &own, condition)?;
    }
    let folder_id = live_folder(db, &place, &kind, str_of(&input, "folderId"), "folderId").await?;
    db.query(
        "INSERT INTO custom_fields (sub_account_id, account_id, id, kind, index_type) VALUES ($1, $2, $3, $4, $5)",
        &[text(&place.sub_account_id), text(&place.account_id), text(&id), text(&kind), text(index_type_of(&type_))],
    )
    .await?;
    db.query(
        "INSERT INTO field_definitions (sub_account_id, account_id, id, kind, key, name, type, folder_id, required, options, formula, condition, option_images)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::jsonb, $11::jsonb, $12::jsonb, $13::jsonb)",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(&kind),
            text(&key),
            text(&name),
            text(&type_),
            text(&folder_id),
            Param::from(input.get("required").and_then(Value::as_bool).unwrap_or(false)),
            Param::json(&json!(options)),
            formula.as_ref().map_or(Param::Null, Param::json),
            condition.as_ref().map_or(Param::Null, Param::json),
            Param::json(&option_images),
        ],
    )
    .await?;
    let made = load_field(db, &place, &id, false).await?.ok_or_else(|| Error::other("a new field came back empty"))?;
    if made.type_ == "calculated" {
        let mut all = defs;
        all.push(made.clone());
        reindex_field(db, &place, &made.kind, &all).await?;
    }
    log_field(&ctx, None, &made);
    Ok(field_out(&made))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = match load_field(db, &place, str_of(&input, "id").unwrap_or(""), true).await? {
        Some(before) if before.deleted_at.is_none() => before,
        _ => return Err(not_found().into()),
    };
    let defs = load_fields(db, &place, Some(&before.kind), LoadFields::default()).await?;
    let type_ = str_of(&input, "type").map_or_else(|| before.type_.clone(), str::to_owned);
    let own = Own { id: &before.id, name: &before.name, kind: &before.kind };
    let formula = if type_ == "calculated" { input.get("formula").filter(|f| !f.is_null()).cloned().or_else(|| before.formula.clone()) } else { None };
    if type_ == "calculated" && formula.is_none() {
        return Err(invalid("formula", "A calculated field needs a formula.").into());
    }
    if let Some(formula) = formula.as_ref().filter(|f| truthy(f)) {
        check_formula(&defs, &own, formula)?;
    }
    let retyped = type_ != before.type_ && holds_values(db, &place, &before).await? > 0;
    if retyped && (before.type_.as_str(), type_.as_str()) != ("text", "date") {
        return Err(invalid("type", format!("{} holds values, so its type cannot change. Make a new field instead.", before.name)).into());
    }
    let given_condition = input.get("condition");
    let condition = match given_condition {
        None => before.condition.clone(),
        Some(Value::Null) => None,
        Some(given) => Some(given.clone()),
    };
    if let Some(condition) = condition.as_ref().filter(|c| truthy(c) && given_condition.is_some()) {
        check_condition(&defs, &own, condition)?;
    }
    let given_options = strings(input.get("options"));
    let options = if given_options.is_none() && type_ == before.type_ { before.options.clone() } else { check_options(&type_, Some(given_options.as_deref().unwrap_or(&before.options)))? };
    let renamed = json_object(input.get("renamedOptions").unwrap_or(&Value::Null));
    for (old, new) in &renamed {
        if !before.options.contains(old) || options.contains(old) || !options.iter().any(|o| Some(o.as_str()) == new.as_str()) {
            return Err(invalid(format!("renamedOptions.{old}"), "Name an option the field has now and leaves out of options, and the option there that takes its place.").into());
        }
    }
    let pictures: JsonObject =
        json_object(&before.option_images).into_iter().map(|(option, image)| (renamed.get(&option).and_then(Value::as_str).map_or(option.clone(), str::to_owned), image)).collect();
    let folder_id = match str_of(&input, "folderId") {
        None => before.folder_id.clone(),
        Some(given) => live_folder(db, &place, &before.kind, Some(given), "folderId").await?,
    };
    let option_images = check_option_images(&ctx, &type_, &options, &Value::Object(pictures), input.get("optionImages").and_then(Value::as_object)).await?;
    let next = FieldDef {
        name: str_of(&input, "name").map_or_else(|| before.name.clone(), str::to_owned),
        type_,
        folder_id,
        required: input.get("required").and_then(Value::as_bool).unwrap_or(before.required),
        options,
        option_images,
        formula,
        condition,
        deleted_at: None,
        ..before.clone()
    };
    if names_its_kind(db, &place, &before).await? {
        if !next.required {
            return Err(invalid("required", format!("{} names every {}, so it stays required.", before.name, kind_word(db, &place, &before.kind).await?)).into());
        }
        if next.type_ != before.type_ {
            return Err(invalid("type", format!("{} names every {}, so it stays a text field.", before.name, kind_word(db, &place, &before.kind).await?)).into());
        }
    }
    if same_value(&field_snapshot(&next), &field_snapshot(&before)) {
        return Ok(kept(&ctx, field_out(&before)));
    }
    if retyped {
        texts_to_dates(db, &place, &before, input.get("dateOrder")).await?;
    }
    let mut asked = next_of(&next);
    asked.insert("renamedOptions".into(), Value::Object(renamed));
    let after = write_field(db, &place, &before, &asked).await?;
    log_field(&ctx, Some(&before), &after);
    Ok(field_out(&after))
}

async fn usage(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let all = load_fields(db, &place, None, LoadFields::default()).await?;
    let lists = rows(
        db,
        "SELECT id, name, kind, filter, columns, sort FROM smart_lists WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let mut out = Vec::new();
    for id in strings(input.get("ids")).unwrap_or_default() {
        let Some(def) = all.iter().find(|d| d.id == id) else { return Err(not_found().into()) };
        let mut used_by = Vec::new();
        for list in lists.iter().filter(|l| l.string("kind") == def.kind) {
            let filter = list.value("filter");
            let mut named = filter_fields(Some(&filter).filter(|f| !f.is_null()));
            named.extend(strings(Some(&list.value("columns"))).unwrap_or_default());
            named.extend(list.value("sort").as_array().into_iter().flatten().map(|s| s.get("field").and_then(Value::as_str).unwrap_or("").to_owned()));
            if named.contains(&def.key) {
                used_by.push(json!({ "kind": "smart-list", "id": list.string("id"), "name": list.string("name") }));
            }
        }
        for d in all.iter().filter(|d| d.id != id && (inputs_of(d).contains(&id) || d.condition_field_id() == Some(id.as_str()))) {
            used_by.push(json!({ "kind": "custom-field", "id": d.id, "name": d.name }));
        }
        let inserts = ["contact", "company", "opportunity"].contains(&def.kind.as_str()).then(|| format!("{}.{}", def.kind, def.key));
        used_by.extend(madops_base::record::used_by(&ctx, "field", &id, inserts.as_deref()).await?);
        out.push(json!({ "id": id, "values": holds_values(db, &place, def).await?, "usedBy": used_by }));
    }
    Ok(json!({ "fields": out }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let ids = unique(strings(input.get("ids")).unwrap_or_default());
    let all = load_fields(db, &place, None, LoadFields::default()).await?;
    let mut deleted = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let def = match load_field(db, &place, id, true).await? {
            Some(def) if def.deleted_at.is_none() => def,
            _ => return Err(not_found().into()),
        };
        if let Some(user) = all.iter().find(|d| d.type_ == "calculated" && !ids.contains(&d.id) && inputs_of(d).contains(id)) {
            return Err(invalid(format!("ids.{i}"), format!("{} is calculated from {}. Delete or change {} first.", user.name, def.name, user.name)).into());
        }
        if names_its_kind(db, &place, &def).await? {
            return Err(invalid(format!("ids.{i}"), format!("{} names every {}, so it cannot be deleted.", def.name, kind_word(db, &place, &def.kind).await?)).into());
        }
        if ctx.not_by_a_person() {
            let values = holds_values(db, &place, &def).await?;
            if values > AGENT_BULK_LIMIT as i64 && !ctx.approved {
                return Err(NeedsPerson {
                    kind: SensitiveKind::BulkDelete,
                    message: format!("{} holds values on {values} Records, more than {AGENT_BULK_LIMIT}, so a person must approve deleting it.", def.name),
                    count: None,
                    cost: None,
                    later: false,
                }
                .into());
            }
        }
        let mut next = next_of(&def);
        next.insert("deletedAt".into(), Value::String(iso_ms(database_now(db).await?)));
        let after = write_field(db, &place, &def, &next).await?;
        log_field(&ctx, Some(&def), &after);
        deleted.push(id.clone());
    }
    Ok(json!({ "deleted": deleted }))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let kind = str_of(&input, "kind").unwrap_or("contact").to_owned();
    let hidden: HashSet<&str> = ctx.visibility.hidden_fields.iter().map(String::as_str).collect();
    let fields: Vec<Value> = load_fields(db, &place, Some(&kind), LoadFields::default()).await?.iter().filter(|d| !hidden.contains(d.key.as_str())).map(field_out).collect();
    let folders: Vec<Value> = folders_of(db, &place, &kind).await?.iter().map(folder_out).collect();
    Ok(json!({ "fields": fields, "folders": folders }))
}

async fn folder_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let kind = str_of(&input, "kind").unwrap_or("contact").to_owned();
    ensure_default_folder(db, &place, &kind).await?;
    let last = one(db, "SELECT max(position) AS p FROM field_folders WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&kind)])
        .await?;
    let after = (last.and_then(|r| r.i64("p")).unwrap_or(0) + 1).min(LAST_POSITION);
    let made = one(
        db,
        &format!("INSERT INTO field_folders (sub_account_id, account_id, id, kind, name, position) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {FOLDER_COLUMNS}"),
        &[text(&place.sub_account_id), text(&place.account_id), text(new_id()), text(&kind), text(str_of(&input, "name").unwrap_or("")), Param::from(int_of(&input, "position").unwrap_or(after))],
    )
    .await?
    .ok_or_else(|| Error::other("a new folder came back empty"))?;
    let folder = to_folder(&made);
    log_folder(&ctx, None, &folder);
    Ok(folder_out(&folder))
}

async fn folder_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = match load_folder(db, &place, str_of(&input, "id").unwrap_or(""), true).await? {
        Some(before) if before.deleted_at.is_none() => before,
        _ => return Err(not_found().into()),
    };
    let name = str_of(&input, "name").map_or_else(|| before.name.clone(), str::to_owned);
    let position = int_of(&input, "position").unwrap_or(before.position);
    if name == before.name && position == before.position {
        return Ok(kept(&ctx, folder_out(&before)));
    }
    let saved = one(
        db,
        &format!("UPDATE field_folders SET name = $4, position = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {FOLDER_COLUMNS}"),
        &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), text(&name), Param::from(position)],
    )
    .await?
    .ok_or_else(|| Error::other("a folder went missing while it was written"))?;
    let after = to_folder(&saved);
    log_folder(&ctx, Some(&before), &after);
    Ok(folder_out(&after))
}

async fn folder_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let Some(before) = load_folder(db, &place, &id, true).await? else {
        let kinds = rows(db, "SELECT DISTINCT kind FROM field_definitions WHERE sub_account_id = $1 AND account_id = $2", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
        if kinds.iter().map(|k| k.string("kind")).chain(["contact".to_owned()]).any(|kind| default_folder_id(&place, &kind) == id) {
            return Err(invalid("id", "The default folder cannot be deleted.").into());
        }
        return Err(not_found().into());
    };
    if before.deleted_at.is_some() {
        return Err(not_found().into());
    }
    if before.is_default {
        return Err(invalid("id", "The default folder cannot be deleted.").into());
    }
    let home = ensure_default_folder(db, &place, &before.kind).await?;
    let moved: Vec<FieldDef> = load_fields(db, &place, Some(&before.kind), LoadFields { lock: true, ..LoadFields::default() }).await?.into_iter().filter(|d| d.folder_id == before.id).collect();
    for def in &moved {
        let mut next = next_of(def);
        next.insert("folderId".into(), Value::String(home.clone()));
        let after = write_field(db, &place, def, &next).await?;
        log_field(&ctx, Some(def), &after);
    }
    let saved = one(
        db,
        &format!("UPDATE field_folders SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {FOLDER_COLUMNS}"),
        &[text(&place.sub_account_id), text(&place.account_id), text(&before.id)],
    )
    .await?
    .ok_or_else(|| Error::other("a folder went missing while it was written"))?;
    log_folder(&ctx, Some(&before), &to_folder(&saved));
    let moved_ids: Vec<&str> = moved.iter().map(|d| d.id.as_str()).collect();
    Ok(json!({ "id": before.id, "movedFieldIds": moved_ids }))
}

pub async fn restore_folder(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    let saved = match state {
        None => {
            one(
                db,
                "UPDATE field_folders SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                &[text(&place.sub_account_id), text(&place.account_id), text(id)],
            )
            .await?
        }
        Some(state) => {
            one(
                db,
                "UPDATE field_folders SET name = $4, position = $5, deleted_at = $6, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                &[text(&place.sub_account_id), text(&place.account_id), text(id), plain(state.get("name")), plain(state.get("position")), plain(state.get("deletedAt"))],
            )
            .await?
        }
    };
    Ok(saved.map_or(0, |r| row_version(&r, "version")))
}

fn given(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

pub async fn restore_field(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    let Some(before) = load_field(db, place, id, true).await? else { return Ok(0) };
    let defs: Vec<FieldDef> = load_fields(db, place, Some(&before.kind), LoadFields { lock: true, ..LoadFields::default() }).await?.into_iter().filter(|d| d.id != id).collect();
    let own = Own { id, name: &before.name, kind: &before.kind };
    match state {
        Some(state) if given(state.get("deletedAt")).is_none() => {
            let taken = if before.deleted_at.is_some() { defs.iter().find(|d| d.key == before.key) } else { None };
            if let Some(taken) = taken {
                return Err(invalid(
                    "entryId",
                    format!("The key \"{}\" now belongs to the field \"{}\", so {} cannot come back. Rename or delete that field first.", before.key, taken.name, before.name),
                )
                .into());
            }
            let formula = given(state.get("formula")).filter(|f| truthy(f));
            if let Some(formula) = formula.filter(|_| state.get("type").and_then(Value::as_str) == Some("calculated")) {
                if check_formula(&defs, &own, formula).is_err() {
                    return Err(invalid(
                        "entryId",
                        format!("Putting back the formula of {} would use a deleted field or make calculated fields loop. Change the fields it uses first.", before.name),
                    )
                    .into());
                }
            }
            if let Some(condition) = given(state.get("condition")).filter(|c| truthy(c)) {
                if check_condition(&defs, &own, condition).is_err() {
                    return Err(invalid(
                        "entryId",
                        format!("Putting back when {} shows would depend on a deleted field or make a circle. Change the fields it depends on first.", before.name),
                    )
                    .into());
                }
            }
        }
        _ if before.deleted_at.is_none() => {
            if let Some(user) = defs.iter().find(|d| d.type_ == "calculated" && inputs_of(d).iter().any(|i| i == id)) {
                return Err(invalid("entryId", format!("{} is calculated from {}, so {} cannot be deleted. Delete or change {} first.", user.name, before.name, before.name, user.name)).into());
            }
        }
        _ => {}
    }
    let next = match state {
        None => {
            let mut next = next_of(&before);
            next.insert("deletedAt".into(), Value::String(iso_ms(database_now(db).await?)));
            next
        }
        Some(state) => {
            let mut next = Map::new();
            for key in ["name", "type", "folderId", "required", "options"] {
                if let Some(value) = state.get(key) {
                    next.insert(key.into(), value.clone());
                }
            }
            next.insert("optionImages".into(), given(state.get("optionImages")).cloned().unwrap_or_else(|| json!({})));
            for key in ["formula", "condition", "deletedAt"] {
                next.insert(key.into(), given(state.get(key)).cloned().unwrap_or(Value::Null));
            }
            next
        }
    };
    if next.get("deletedAt").is_none_or(Value::is_null) {
        ensure_default_folder(db, place, &before.kind).await?;
    }
    Ok(write_field(db, place, &before, &next).await?.version)
}

pub fn tools(_records: &Arc<Records>) -> Vec<Tool> {
    let create = record_tool(Tool {
        name: "custom-fields.create",
        title: "Add a custom field",
        description: "Adds a custom field to a kind of Record. Its key is the slug of its name and never changes, even when the field is renamed.",
        input: z::object([
            ("kind", FIELD_RECORD_KIND.clone().default("contact")),
            ("name", z::string().trim().min(1)),
            ("type", FIELD_TYPE.clone()),
            ("folderId", ID.clone().optional()),
            ("required", z::boolean().default(false)),
            ("options", z::array(z::string()).optional()),
            ("optionImages", z::record(z::string(), ID.clone()).optional().describe("A picture for some options of a choice field: the option's text to a Media library image id (media.files.list).")),
            ("formula", FORMULA.clone().optional()),
            ("condition", FIELD_CONDITION.clone().optional()),
        ]),
        output: CUSTOM_FIELD.clone(),
        tables: vec!["custom_fields", "field_definitions", "field_folders", "custom_field_index"],
        includes: vec![MEDIA_READ],
        action_class: ActionClass::Reversible,
        permission: SETTINGS,
        copy: configuration(),
        examples: vec![json!({ "kind": "contact", "name": "Budget", "type": "money" })],
        handler: handler(create),
        ..Tool::default()
    });

    let update = record_tool(Tool {
        name: "custom-fields.update",
        title: "Change a custom field",
        description: "Renames a custom field (its key stays), moves it to another folder, makes it required, changes its options, formula or condition, or changes its type while it holds no values. A text field whose values are all dates can become a date field with them.",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().trim().min(1).optional()),
            ("type", FIELD_TYPE.clone().optional()),
            ("dateOrder", DATE_ORDER.clone()),
            ("folderId", ID.clone().optional()),
            ("required", z::boolean().optional()),
            ("options", z::array(z::string()).optional().describe("The whole list. A Record keeps an option that is taken away; to change an option's words, name it in renamedOptions too.")),
            (
                "renamedOptions",
                z::record(z::string(), z::string())
                    .optional()
                    .describe("Options that got new words: the old text to its text in options. Records, smart lists, Workflows and imports that say the old one then mean the new one."),
            ),
            (
                "optionImages",
                z::record(z::string(), ID.clone())
                    .optional()
                    .describe("Replaces the options' pictures: each option's text to a Media library image id (media.files.list); an option left out shows none."),
            ),
            ("formula", FORMULA.clone().optional()),
            ("condition", FIELD_CONDITION.clone().nullable().optional()),
        ]),
        output: CUSTOM_FIELD.clone(),
        tables: vec!["field_definitions", "custom_fields", "custom_field_index"],
        includes: vec![MEDIA_READ],
        action_class: ActionClass::Reversible,
        permission: SETTINGS,
        copy: configuration(),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Annual budget" })],
        handler: handler(update),
        ..Tool::default()
    });

    let usage = record_tool(Tool {
        name: "custom-fields.usage",
        title: "What uses custom fields",
        description: "Before deleting fields: how many Records hold a value in each, and which smart lists, fields, workflows, snippets, email templates and forms use it (of those you can see).",
        includes: USED_BY_READS.to_vec(),
        input: z::object([("ids", list_param(ID.clone()))]),
        output: z::object([(
            "fields",
            z::array(z::object([
                ("id", ID.clone()),
                ("values", z::number().int()),
                ("usedBy", z::array(z::object([("kind", z::string()), ("id", ID.clone()), ("name", z::string())]))),
            ])),
        )]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: VIEW,
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(usage),
        ..Tool::default()
    });

    let remove = record_tool(Tool {
        name: "custom-fields.delete",
        title: "Delete custom fields",
        description: "Deletes custom fields in one step that can be undone; their values are kept for the undo. A field that a calculated field uses cannot be deleted until that one is.",
        input: z::object([("ids", z::array(ID.clone()).min(1))]),
        output: z::object([("deleted", z::array(ID.clone()))]),
        tables: vec!["field_definitions", "custom_field_index"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: SETTINGS,
        copy: configuration(),
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(remove),
        ..Tool::default()
    });

    let list = record_tool(Tool {
        name: "custom-fields.list",
        title: "List custom fields",
        mcp_core: true,
        description: "Use this to see the custom fields of one kind of Record (Contacts unless kind says otherwise) and their folders. Each field's key is what filters, columns and updates use for it.",
        input: z::object([("kind", FIELD_RECORD_KIND.clone().default("contact"))]),
        output: z::object([("fields", z::array(CUSTOM_FIELD.clone())), ("folders", z::array(FIELD_FOLDER.clone()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: VIEW,
        examples: vec![json!({ "kind": "contact" })],
        handler: handler(list),
        ..Tool::default()
    });

    let folder_create = record_tool(Tool {
        name: "custom-field-folders.create",
        title: "Add a field folder",
        description: "Adds a folder that groups a kind's custom fields on its Records' pages.",
        input: z::object([("kind", FIELD_RECORD_KIND.clone().default("contact")), ("name", z::string().trim().min(1)), ("position", position().optional())]),
        output: FIELD_FOLDER.clone(),
        tables: vec!["field_folders"],
        action_class: ActionClass::Reversible,
        permission: SETTINGS,
        copy: configuration(),
        examples: vec![json!({ "kind": "contact", "name": "Billing" })],
        handler: handler(folder_create),
        ..Tool::default()
    });

    let folder_update = record_tool(Tool {
        name: "custom-field-folders.update",
        title: "Change a field folder",
        description: "Use this to rename a field folder (id from custom-fields.list, which lists a kind of Record's folders) or move it to another place among them; its fields stay in it.",
        input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).optional()), ("position", position().optional())]),
        output: FIELD_FOLDER.clone(),
        tables: vec!["field_folders"],
        action_class: ActionClass::Reversible,
        permission: SETTINGS,
        copy: configuration(),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Billing" })],
        handler: handler(folder_update),
        ..Tool::default()
    });

    let folder_delete = record_tool(Tool {
        name: "custom-field-folders.delete",
        title: "Delete a field folder",
        description: "Deletes a field folder. Its fields move to the kind's default folder and keep their values. The default folder cannot be deleted.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("movedFieldIds", z::array(ID.clone()))]),
        tables: vec!["field_folders", "field_definitions"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: SETTINGS,
        copy: configuration(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(folder_delete),
        ..Tool::default()
    });

    vec![create, update, usage, remove, list, folder_create, folder_update, folder_delete]
}

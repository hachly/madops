// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, NestedCallOptions};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::indexmap::IndexSet;
use madops_base::js::js_keys;
use madops_base::json::JsonObject;
use madops_base::params;
use madops_base::record::{
    CellReader, ColumnTargets, FieldDef, FilePut, IMPORT_UNDONE_SQL, ImportTable, MappedColumn, NewLink, Place, RejectedFile, RejectedRow, RowResult, SharedState,
    StoredFields, acting_user, add_links, add_rejected_file, apply_values, changed, check_required, column_index, db_of, default_owner, find_records,
    hidden_keys, invalid, json_object, link_snapshot, load_fields, load_link_label, mapped_column, not_found, nothing_imported, one, place_of,
    read_import_file, record_lines, reindex, require_kind_right, require_right, resolve_kind, row_cells, row_reason, rows, state_of,
};
use madops_base::shared::js::{to_lower, trim};
use madops_base::tool::RoleAction;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

use crate::objects::{Object, live, object_for, object_id_of};
use crate::records::{RECORD_LINE, save, seen, shown, snapshot, value_holder};
use crate::string;

pub const IMPORT_OWNER: &str = "custom-object-import";

struct LinkColumn {
    column: String,
    index: usize,
    label_id: String,
    other_kind: String,
    to: bool,
    match_by: String,
}

async fn other_object(db: &Db, p: &Place, kind: &str) -> Result<Option<Object>, Error> {
    match object_id_of(kind) {
        Some(id) => live(db, p, id, false).await,
        None => Ok(None),
    }
}

async fn check_match_by(db: &Db, p: &Place, kind: &str, key: &str, path: &str) -> Result<(), Error> {
    match kind {
        "contact" => {
            if key != "email" {
                return Err(invalid(path, "Contacts are found by email: set matchBy to \"email\".").into());
            }
        }
        "company" => {
            if key != "domain" {
                return Err(invalid(path, "Companies are found by domain: set matchBy to \"domain\".").into());
            }
        }
        _ => {
            let other = other_object(db, p, kind).await?;
            if let Some(o) = &other {
                let defs = load_fields(db, p, Some(kind), Default::default()).await?;
                if defs.iter().find(|d| d.key == key).is_some_and(|d| o.unique.contains(&d.id)) {
                    return Ok(());
                }
            }
            let plural = other.as_ref().map_or(kind, |o| o.plural.as_str());
            return Err(invalid(path, format!("Records of {plural} are found by a unique field; \"{key}\" is not one.")).into());
        }
    }
    Ok(())
}

async fn mapping(
    db: &Db,
    p: &Place,
    object: &Object,
    header: &[String],
    mapping: &JsonObject,
    defs: &[FieldDef],
    hidden: &BTreeSet<String>,
) -> Result<(Vec<MappedColumn>, Vec<LinkColumn>), Error> {
    let mut columns = vec![];
    let mut links = vec![];
    let kind = object.kind();
    for column in js_keys(mapping) {
        let target = &mapping[column];
        if target.is_null() {
            continue;
        }
        if let Some(key) = target.as_str() {
            columns.push(mapped_column(
                header,
                column,
                key,
                &ColumnTargets {
                    standard: &[],
                    custom: &|key| defs.iter().any(|d| d.key == key),
                    hidden: &|key| hidden.contains(key),
                    unknown: Some(&|key| format!("{} has no field \"{key}\".", object.plural)),
                },
            )?);
            continue;
        }
        let index = column_index(header, column)?;
        let id = string(&target["link"]["labelId"]);
        let label = load_link_label(db, p, id)
            .await?
            .filter(|l| l.deleted_at.is_none() && (l.from_kind == kind || l.to_kind == kind))
            .ok_or_else(|| invalid(format!("mapping.{column}"), format!("There is no link label {id} for {}.", object.plural)))?;
        let to = label.to_kind == kind;
        let other_kind = if to { label.from_kind } else { label.to_kind };
        let match_by = string(&target["link"]["matchBy"]);
        check_match_by(db, p, &other_kind, match_by, &format!("mapping.{column}.link.matchBy")).await?;
        links.push(LinkColumn {
            column: column.clone(),
            index,
            label_id: label.id,
            other_kind,
            to,
            match_by: match_by.into(),
        });
    }
    Ok((columns, links))
}

async fn find_others(ctx: &Ctx, p: &Place, link: &LinkColumn, values: &[(usize, &str, &str)]) -> Result<HashMap<String, Vec<String>>, Error> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let wanted: Vec<_> = values
        .iter()
        .map(|(_, _, value)| to_lower(trim(value)))
        .filter(|v| !v.is_empty())
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect();
    if wanted.is_empty() {
        return Ok(out);
    }
    let kind = link.other_kind.as_str();
    if matches!(kind, "contact" | "company") {
        let (tool, key) = if kind == "contact" {
            ("contacts.list", "contacts")
        } else {
            ("companies.list", "companies")
        };
        for (i, batch) in wanted.chunks(200).enumerate() {
            let mut cursor = String::new();
            loop {
                let mut input = json!({"filter": {"field": link.match_by, "op": "is", "value": batch}, "limit": 500});
                if !cursor.is_empty() {
                    input["cursor"] = json!(cursor);
                }
                let options = NestedCallOptions {
                    key: Some(format!("{}:{}:{cursor}", link.column, i * 200)),
                    ..Default::default()
                };
                let page = ctx.tools().call_with(tool, input, options).await?.into_result()?;
                for record in page[key].as_array().into_iter().flatten() {
                    if let (Some(value), Some(id)) = (record[&link.match_by].as_str(), record["id"].as_str()) {
                        out.entry(to_lower(value)).or_default().push(id.to_owned());
                    }
                }
                cursor = string(&page["cursor"]).to_owned();
                if cursor.is_empty() {
                    break;
                }
            }
        }
        return Ok(out);
    }
    let db = db_of(ctx)?;
    if other_object(db, p, kind).await?.is_none() {
        return Ok(out);
    }
    let defs = load_fields(db, p, Some(kind), Default::default()).await?;
    let Some(def) = defs.iter().find(|d| d.key == link.match_by) else {
        return Ok(out);
    };
    let found = rows(
        db,
        "SELECT s.record_id AS id, lower(btrim(s.fields ->> $4)) AS v FROM record_state s
     JOIN records r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id AND r.deleted_at IS NULL
     WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.kind = $3 AND lower(btrim(s.fields ->> $4)) = ANY ($5::text[])",
        params![&p.sub_account_id, &p.account_id, kind, &def.id, wanted],
    )
    .await?;
    let ids: Vec<_> = found.iter().map(|r| r.string("id")).collect();
    let records = find_records(db, p, &ids, false).await?;
    for row in found {
        let id = row.string("id");
        if records.get(&id).is_some_and(|r| seen(ctx, r)) {
            out.entry(row.string("v")).or_default().push(id);
        }
    }
    Ok(out)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Outcome {
    row: usize,
    outcome: &'static str,
    record_id: Option<String>,
    reason: Option<String>,
    unlinked: Vec<Value>,
}

struct Pending {
    row: usize,
    record: StoredFields,
}

#[derive(Default)]
struct Import {
    results: Vec<Outcome>,
    add: Vec<Pending>,
    update: Vec<Pending>,
}

impl Import {
    fn reject(&mut self, row: usize, reason: String) {
        self.results.push(Outcome {
            row,
            outcome: "rejected",
            record_id: None,
            reason: Some(reason),
            unlinked: vec![],
        });
    }
}

async fn plan(
    ctx: &Ctx,
    p: &Place,
    object: &Object,
    defs: &[FieldDef],
    given: Vec<Result<JsonObject, String>>,
    update_existing: bool,
) -> Result<Import, Error> {
    let db = db_of(ctx)?;
    let unique: Vec<_> = defs.iter().filter(|d| object.unique.contains(&d.id)).collect();
    let mut import = Import::default();
    let mut in_file = HashMap::new();
    let mut updating = HashMap::new();
    for (i, parsed) in given.into_iter().enumerate() {
        let row = i + 1;
        let fields = match parsed {
            Ok(fields) => fields,
            Err(reason) => {
                import.reject(row, reason);
                continue;
            }
        };
        let mut clash = None;
        let mut matched = None;
        let mut keys = Vec::new();
        for def in &unique {
            let Some(value) = fields.get(&def.id).filter(|v| !v.is_null()) else {
                continue;
            };
            let name = &def.name;
            let shown = shown(value);
            let key = format!("{}:{}", def.id, to_lower(trim(&shown)));
            if let Some(earlier) = in_file.get(&key) {
                clash = Some(format!("Row {earlier} has the same {name} \"{shown}\", and {name} is unique."));
                break;
            }
            keys.push(key);
            if let Some(holder) = value_holder(db, p, object, def, value, &[]).await? {
                if matched.as_ref() == Some(&holder) {
                    continue;
                }
                let records = find_records(db, p, std::slice::from_ref(&holder), false).await?;
                let visible = records.get(&holder).is_some_and(|r| seen(ctx, r));
                if update_existing && visible && matched.is_none() {
                    if let Some(earlier) = updating.get(&holder) {
                        clash = Some(format!("Row {earlier} already updates this Record."));
                        break;
                    }
                    matched = Some(holder);
                } else {
                    let by = if visible { format!(" by {holder}") } else { String::new() };
                    clash = Some(format!("The {name} \"{shown}\" is taken{by}, and {name} is unique."));
                }
            }
        }
        if clash.is_none() && update_existing && !unique.iter().any(|d| fields.get(&d.id).is_some_and(|v| !v.is_null())) {
            let named = defs.iter().find(|d| d.id == object.name_field_id).and_then(|d| Some((d, fields.get(&d.id)?)));
            if let Some((def, value)) = named
                && let Some(holder) = value_holder(db, p, object, def, value, &[]).await?
                && find_records(db, p, std::slice::from_ref(&holder), false).await?.get(&holder).is_some_and(|r| seen(ctx, r))
            {
                if let Some(earlier) = updating.get(&holder) {
                    clash = Some(format!("Row {earlier} already updates this Record."));
                } else if value_holder(db, p, object, def, value, std::slice::from_ref(&holder)).await?.is_some() {
                    clash = Some(format!("Several {} are called \"{}\", so this row does not say which to update.", object.plural, shown(value)));
                } else {
                    matched = Some(holder);
                }
            }
        }
        if let Some(reason) = clash {
            import.reject(row, reason);
            continue;
        }
        in_file.extend(keys.into_iter().map(|key| (key, row)));
        let (id, outcome, pending) = match matched {
            Some(id) => {
                updating.insert(id.clone(), row);
                (id, "updated", &mut import.update)
            }
            None => (new_id(), "added", &mut import.add),
        };
        pending.push(Pending {
            row,
            record: StoredFields { id: id.clone(), fields },
        });
        import.results.push(Outcome {
            row,
            outcome,
            record_id: Some(id),
            reason: None,
            unlinked: vec![],
        });
    }
    Ok(import)
}

async fn write_records(ctx: &Ctx, p: &Place, object: &Object, import: &Import, defs: &[FieldDef]) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let owner = default_owner(ctx);
    let kind = object.kind();
    for batch in import.add.chunks(1000) {
        let ids: Vec<_> = batch.iter().map(|a| a.record.id.as_str()).collect();
        let fields: Vec<_> = batch.iter().map(|a| json!({"record_id": a.record.id, "fields": a.record.fields})).collect();
        db.query(
            "INSERT INTO records (sub_account_id, account_id, kind, id) SELECT $1, $2, $3, unnest($4::uuid[])",
            params![&p.sub_account_id, &p.account_id, &kind, Param::array(&ids)],
        )
        .await?;
        db.query(
            "INSERT INTO record_state (sub_account_id, account_id, record_id, kind, fields, owner_id)
           SELECT $1, $2, x.record_id, $3, x.fields, $5 FROM jsonb_to_recordset($4::jsonb) AS x(record_id uuid, fields jsonb)",
            params![&p.sub_account_id, &p.account_id, &kind, Param::json(&Value::Array(fields)), owner.as_deref()],
        )
        .await?;
        let records: Vec<_> = batch.iter().map(|a| a.record.clone()).collect();
        reindex(db, p, &kind, &records, defs).await?;
        for a in records {
            let state = SharedState {
                owner_id: owner.clone(),
                fields: a.fields,
                ..Default::default()
            };
            changed(ctx, RECORD_LINE, &a.id, None, (&snapshot(&object.id, &state), 1));
        }
    }
    for u in &import.update {
        let id = &u.record.id;
        let Some(record) = find_records(db, p, std::slice::from_ref(id), true).await?.shift_remove(id) else {
            continue;
        };
        let mut next = state_of(&record.shared());
        next.fields.extend(u.record.fields.clone());
        record_lines(ctx, &save(db, p, record, next, defs).await?, None);
    }
    Ok(())
}

async fn link_rows(ctx: &Ctx, p: &Place, import: &mut Import, table: &ImportTable, links: Vec<LinkColumn>) -> Result<(usize, usize), Error> {
    let db = db_of(ctx)?;
    let mut linked = 0;
    let mut unlinked = 0;
    for link in links {
        let wanted: Vec<_> = import
            .add
            .iter()
            .chain(&import.update)
            .filter_map(|a| {
                let value = trim(table.lines[a.row - 1].get(link.index)?.as_str());
                (!value.is_empty()).then_some((a.row, a.record.id.as_str(), value))
            })
            .collect();
        let found = find_others(ctx, p, &link, &wanted).await?;
        let mut want = Vec::new();
        for (row, id, value) in wanted {
            let ids = found.get(&to_lower(value)).map_or(&[][..], Vec::as_slice);
            let reason = match ids {
                [] => {
                    let spec = resolve_kind(db, p, &link.other_kind).await?;
                    format!("No {} you may see has the {} {value}.", spec.word, link.match_by)
                }
                [other] if !other.is_empty() => {
                    let (from_id, to_id) = if link.to {
                        (other.clone(), id.to_owned())
                    } else {
                        (id.to_owned(), other.clone())
                    };
                    want.push(NewLink {
                        from_id,
                        to_id,
                        label_id: link.label_id.clone(),
                    });
                    continue;
                }
                [_] => "No Record matches.".to_owned(),
                _ => format!("{} Records have the {} {value}, so the link is not made.", ids.len(), link.match_by),
            };
            import.results[row - 1].unlinked.push(json!({"column": link.column, "reason": reason}));
            unlinked += 1;
        }
        for made in add_links(db, p, &want).await? {
            changed(ctx, "link", &made.id, None, (&link_snapshot(&made), made.version));
            linked += 1;
        }
    }
    Ok((linked, unlinked))
}

pub async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let object = object_for(db, &p, string(&input["objectId"]), false).await?;
    let kind = object.kind();
    require_kind_right(&ctx, &p, &kind, RoleAction::Create, Some("custom-objects"), Some(RoleAction::Create)).await?;
    let update_existing = input["updateExisting"] == true;
    if update_existing {
        let spec = resolve_kind(db, &p, &kind).await?;
        require_right(&ctx, &p, &spec.module, RoleAction::Edit, &format!("updating existing {}", object.plural)).await?;
    }
    let file_name = string(&input["fileName"]);
    let table = read_import_file(file_name, string(&input["contentBase64"]))?;
    let defs = load_fields(db, &p, Some(&kind), Default::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    let (columns, links) = mapping(db, &p, &object, &table.header, &json_object(&input["mapping"]), &defs, &hidden).await?;
    let reader = CellReader::load(db, &p, input.get("dateOrder")).await?;
    let mut parsed = Vec::new();
    for cells in &table.lines {
        let given = reader.values(&defs, &row_cells(cells, &columns).custom);
        let fields = apply_values(&defs, &JsonObject::new(), &given, &hidden, "fields")
            .and_then(|fields| check_required(&defs, &fields, "fields", None).map(|_| fields));
        parsed.push(match fields {
            Ok(fields) => Ok(fields),
            Err(error) => Err(row_reason(error.into())?),
        });
    }
    let mut import = plan(&ctx, &p, &object, &defs, parsed, update_existing).await?;
    if import.add.is_empty() && import.update.is_empty() {
        let reasons: Vec<_> = import
            .results
            .into_iter()
            .map(|r| RowResult {
                row: r.row as i64,
                reason: r.reason,
            })
            .collect();
        return Err(nothing_imported(file_name, &reasons).into());
    }
    write_records(&ctx, &p, &object, &import, &defs).await?;
    let (linked, unlinked) = link_rows(&ctx, &p, &mut import, &table, links).await?;
    let added = import.add.len();
    let updated = import.update.len();
    let rows = table.lines.len();
    let id = new_id();
    let rejected_rows: Vec<_> = import
        .results
        .iter()
        .filter(|r| r.outcome == "rejected")
        .map(|r| RejectedRow {
            row: r.row as i64,
            reason: r.reason.clone(),
            cells: table.lines[r.row - 1].clone(),
        })
        .collect();
    let rejected = rejected_rows.len();
    let store = ctx
        .services
        .seams()
        .find::<dyn FilePut>()
        .ok_or_else(|| Error::other("No file store is registered"))?;
    let rejected_file_id = add_rejected_file(
        &ctx,
        store.as_ref(),
        RejectedFile {
            owner_kind: IMPORT_OWNER,
            owner_id: &id,
            file_name,
            header: &table.header,
            rows: &rejected_rows,
            reason_last: false,
        },
    )
    .await?;
    let principal = &ctx.tenant.principal;
    db.query("INSERT INTO custom_object_imports (sub_account_id, account_id, id, object_id, file_name, status, rows, added, updated, rejected, linked, unlinked, results,
           created_by_kind, created_by_id, rejected_file_id, created_for, entry_id)
         VALUES ($1, $2, $3, $4, $5, 'finished', $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
         params![&p.sub_account_id, &p.account_id, &id, &object.id, file_name, rows, added, updated, rejected, linked, unlinked,
            Param::json(&json!(import.results)), principal.kind.as_str(), &principal.id, rejected_file_id.as_deref(), acting_user(&ctx.tenant), ctx.activity.entry_id()]).await?;
    ctx.activity.event(BusinessEventInput::new(
        "custom-objects.imported",
        json_object(&json!({
            "importId": id, "objectId": object.id, "rows": rows, "added": added, "updated": updated,
            "rejected": rejected, "linked": linked, "unlinked": unlinked
        })),
    ));
    Ok(
        json!({"id": id, "status": "finished", "rows": rows, "added": added, "updated": updated, "rejected": rejected,
        "linked": linked, "unlinked": unlinked, "rejectedFileId": rejected_file_id, "undone": false}),
    )
}

pub async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let p = place_of(&ctx.tenant)?;
    let job = one(
        db,
        &format!(
            "SELECT i.id, i.object_id, i.status, i.rows, i.added, i.updated, i.rejected, i.linked, i.unlinked, i.rejected_file_id, i.results,
                {IMPORT_UNDONE_SQL} AS undone
         FROM custom_object_imports i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $3"
        ),
        params![&p.sub_account_id, &p.account_id, string(&input["id"])],
    )
    .await?
    .ok_or_else(not_found)?;
    let mut out = json!({"id": job.value("id"), "status": job.value("status"), "rows": job.value("rows"),
        "added": job.value("added"), "updated": job.value("updated"), "rejected": job.value("rejected"),
        "linked": job.value("linked"), "unlinked": job.value("unlinked"), "rejectedFileId": job.value("rejected_file_id"), "undone": job.value("undone")});
    if input["results"] == true {
        out["results"] = job.value("results");
    }
    Ok(out)
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NestedCallOptions};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexMap;
use madops_base::json::{JsonObject, iso_ms, stringify};
use madops_base::record::attachments::{CreatedBy, FileOwner, FilePut, OwnedFile, add_owned_file};
use madops_base::record::exports::{ExportFound, ExportHolds, FindExport, HeldKeys, MadeBy, export_owner, needs_export_approval};
use madops_base::record::imports::{
    AddedRecord, ColumnTargets, IMPORT_UNDONE_SQL, RejectedFile, RejectedRow, RowResult, add_rejected_file, column_index, import_file_owner, mapped_columns, nothing_imported, read_import_file,
    row_cells, row_reason, set_added_state,
};
use madops_base::record::{
    CellReader, ContactCounts, DATE_ORDER, EXAMPLE_ID, ExportCsv, FieldDef, ID, ListFields, Place, QueryOptions, Selection, VisibleOptions, acting_user, apply_values, can_see,
    check_fields, check_operators, check_required, db_of, default_owner, export_csv, find_records, invalid, json_object, list_filter_env, not_found, one, phone_country, place_of,
    query_records, record_tool, state_of,
};
use madops_base::shared::person_name::one_line;
use madops_base::shared::phone::phone_and_kind;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolNeed, handler};
use madops_base::visibility::RecordVisibility;
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::company::{Fields, fields_for, new_typed, save_company, visible_company};
use crate::schemas::{EXPORT_JOB, IMPORT_JOB, SELECTION};
use crate::store::{CompanyState, KIND, Typed, contact_counts, empty_state, insert_companies, load_rows, log_company};
use crate::values::{checked_domain, checked_email, checked_phone, text};

const STANDARD: [&str; 6] = ["name", "domain", "phone", "email", "city", "taxNumber"];

pub const IMPORT_OWNER: &str = "company-import";
pub const EXPORT_OWNER: &str = "company-export";

const EXPORT_STANDARD: [&str; 12] = ["name", "domain", "phone", "email", "city", "taxNumber", "ownerId", "followerIds", "tags", "createdAt", "contactCount", "autoCreated"];

struct Outcome {
    row: i64,
    outcome: &'static str,
    company_id: Option<String>,
    reason: Option<String>,
    warnings: Vec<String>,
}

impl Outcome {
    fn to_json(&self) -> Value {
        let mut out = json!({ "row": self.row, "outcome": self.outcome, "companyId": self.company_id, "reason": self.reason });
        if !self.warnings.is_empty() {
            out["warnings"] = json!(self.warnings);
        }
        out
    }

    fn rejected(row: i64, reason: String) -> Self {
        Self { row, outcome: "rejected", company_id: None, reason: Some(reason), warnings: Vec::new() }
    }
}

struct Parsed {
    row: i64,
    typed: Typed,
    fields: JsonObject,
    given: IndexMap<String, String>,
    warnings: Vec<String>,
}

enum Line {
    Parsed(Parsed),
    Done(Outcome),
}

pub fn import_owner() -> Arc<dyn FileOwner> {
    import_file_owner("company_imports")
}

struct FindCompanyExport;

#[async_trait]
impl FindExport for FindCompanyExport {
    async fn find(&self, ctx: &Ctx, place: &Place, owner_id: &str) -> Result<Option<ExportFound>, Error> {
        let job = one(
            db_of(ctx)?,
            "SELECT created_by_kind, created_by_id, created_for, columns FROM company_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text_param(&place.sub_account_id), text_param(&place.account_id), text_param(owner_id)],
        )
        .await?;
        let Some(job) = job else { return Ok(None) };
        let columns: Vec<String> = job.value("columns").as_array().map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        Ok(Some(ExportFound {
            made_by: Some(MadeBy { kind: job.str("created_by_kind"), id: job.str("created_by_id"), for_user: job.str("created_for") }),
            holds: Some(ExportHolds { fields: [(KIND.to_owned(), HeldKeys::Keys(columns))].into_iter().collect(), views: None }),
        }))
    }
}

pub fn export_file_owner() -> Arc<dyn FileOwner> {
    export_owner("companies", RoleAction::Export, Arc::new(FindCompanyExport))
}

fn text_param(value: &str) -> Param {
    madops_base::record::text(value)
}

fn files_of(ctx: &Ctx) -> Result<Arc<dyn FilePut>, Error> {
    ctx.services.seams().get::<dyn FilePut>()
}

async fn import_start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let file_name = input.get("fileName").and_then(Value::as_str).unwrap_or("").to_owned();
    let table = read_import_file(&file_name, input.get("contentBase64").and_then(Value::as_str).unwrap_or(""))?;
    let (header, lines) = (table.header, table.lines);
    let mut mapping = input.get("mapping").and_then(Value::as_object).cloned().unwrap_or_default();
    for (column, target) in &mut mapping {
        let Some(field) = target.get("newField").cloned() else { continue };
        column_index(&header, column)?;
        let options = NestedCallOptions { key: Some(format!("import-column:{column}")), ..NestedCallOptions::default() };
        match ctx.tools().call_with("custom-fields.create", json!({ "kind": KIND, "name": field["name"], "type": field["type"] }), options).await?.into_result() {
            Ok(made) => *target = made["key"].clone(),
            Err(error) if error.code == ErrorCode::Forbidden => return Err(error.into()),
            Err(error) => return Err(invalid(format!("mapping.{column}"), format!("The new field could not be added: {}", error.message)).into()),
        }
    }
    let Fields { defs, hidden } = fields_for(&ctx, db, &place).await?;
    let custom = |key: &str| defs.iter().any(|d| d.key == key);
    let is_hidden = |target: &str| hidden.contains(target);
    let columns = mapped_columns(&header, &mapping, &ColumnTargets { standard: &STANDARD, custom: &custom, hidden: &is_hidden, unknown: None })?;
    if !columns.iter().any(|c| c.field.as_deref() == Some("name")) {
        return Err(invalid("mapping", "Map a column to name: every Company needs one.").into());
    }
    let country = phone_country(db, &place).await?;
    let reader = CellReader::load(db, &place, input.get("dateOrder")).await?;
    let mut parsed: Vec<Line> = Vec::new();
    for (i, cells) in lines.iter().enumerate() {
        let row = i as i64 + 1;
        let mut cells = row_cells(cells, &columns);
        let mut warnings: Vec<String> = Vec::new();
        if let Some(raw) = cells.given.shift_remove("phone") {
            let (number, kind) = phone_and_kind(&raw).map_or((raw.as_str(), None), |(number, kind)| (number, Some(kind)));
            match checked_phone(number, "phone", Some(&country)) {
                Ok(phone) => {
                    cells.given.insert("phone".into(), phone);
                    warnings.extend(kind.map(|kind| format!("Phone: \"{}\" after the number was left out.", one_line(kind))));
                }
                Err(_) => warnings.push(format!("Phone: \"{}\" is not a valid phone number (give it with its country code), so it was left out.", one_line(&raw))),
            }
        }
        let mut given = Map::new();
        given.insert("name".into(), Value::String(cells.given.get("name").cloned().unwrap_or_default()));
        for key in ["domain", "phone", "email", "city", "taxNumber"] {
            if let Some(value) = cells.given.get(key) {
                given.insert(key.into(), Value::String(value.clone()));
            }
        }
        let custom = reader.values(&defs, &cells.custom);
        let attempt = (|| -> Result<(Typed, JsonObject), Error> {
            let typed = new_typed(&Value::Object(given), "", Some(&country))?;
            let fields = apply_values(&defs, &JsonObject::new(), &custom, &hidden, "fields")?;
            check_required(&defs, &fields, "fields", None)?;
            Ok((typed, fields))
        })();
        match attempt {
            Ok((typed, fields)) => parsed.push(Line::Parsed(Parsed { row, typed, fields, given: cells.given, warnings })),
            Err(error) => parsed.push(Line::Done(Outcome::rejected(row, row_reason(error)?))),
        }
    }
    let mut domains: Vec<String> = Vec::new();
    for line in &parsed {
        if let Line::Parsed(p) = line
            && let Some(domain) = &p.typed.domain
            && !domains.contains(domain)
        {
            domains.push(domain.clone());
        }
    }
    db.query(
        "SELECT pg_advisory_xact_lock(hashtextextended('companies.domain:' || $1 || ':' || d, 0)) FROM unnest($2::text[]) AS d ORDER BY d",
        &[text_param(&place.sub_account_id), Param::array(&domains)],
    )
    .await?;
    let found = madops_base::record::rows(
        db,
        "SELECT c.domain, c.id FROM companies c CROSS JOIN LATERAL (SELECT 1 FROM records r WHERE r.sub_account_id = c.sub_account_id AND r.account_id = c.account_id AND r.id = c.id AND r.deleted_at IS NULL OFFSET 0) r
             WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.domain = ANY ($3::text[])",
        &[text_param(&place.sub_account_id), text_param(&place.account_id), Param::array(&domains)],
    )
    .await?;
    let mut held: IndexMap<String, String> = IndexMap::new();
    for r in &found {
        held.insert(r.string("domain"), r.string("id"));
    }
    let held_ids: Vec<String> = held.values().cloned().collect();
    let held_records = find_records(db, &place, &held_ids, false).await?;
    let held_rows = load_rows(db, &place, &held_ids).await?;
    let sees = |id: &str| held_records.get(id).is_some_and(|r| can_see(&ctx, Some(&r.id), r.owner_id.as_deref(), &r.follower_ids));
    let label = |id: &str| {
        if sees(id) {
            format!("{} ({id})", held_rows.get(id).map_or("a Company", |r| r.typed.name.as_str()))
        } else {
            "a Company you may not see".to_owned()
        }
    };
    let update_existing = input.get("updateExisting") == Some(&Value::Bool(true));
    let mut results: Vec<Outcome> = Vec::new();
    let mut to_add: Vec<(Parsed, String)> = Vec::new();
    let mut to_update: Vec<(Parsed, String)> = Vec::new();
    let mut in_file: HashMap<String, i64> = HashMap::new();
    for line in parsed {
        let p = match line {
            Line::Done(outcome) => {
                results.push(outcome);
                continue;
            }
            Line::Parsed(p) => p,
        };
        let domain = p.typed.domain.clone();
        let matched = domain.as_ref().and_then(|d| held.get(d)).cloned();
        if let Some(matched) = matched {
            if update_existing && held_records.contains_key(&matched) && sees(&matched) && !to_update.iter().any(|(_, id)| *id == matched) {
                results.push(Outcome { row: p.row, outcome: "updated", company_id: Some(matched.clone()), reason: None, warnings: p.warnings.clone() });
                to_update.push((p, matched));
            } else {
                results.push(Outcome::rejected(p.row, format!("{} already has the domain {}.", label(&matched), domain.unwrap_or_default())));
            }
            continue;
        }
        if let Some(earlier) = domain.as_ref().and_then(|d| in_file.get(d)) {
            results.push(Outcome::rejected(p.row, format!("Row {earlier} has the same domain {}.", domain.unwrap_or_default())));
            continue;
        }
        if let Some(domain) = &domain {
            in_file.insert(domain.clone(), p.row);
        }
        let id = new_id();
        results.push(Outcome { row: p.row, outcome: "added", company_id: Some(id.clone()), reason: None, warnings: p.warnings.clone() });
        to_add.push((p, id));
    }

    let owner = default_owner(&ctx);
    for batch in to_add.chunks(1000) {
        let rows: Vec<(String, Typed)> = batch.iter().map(|(p, id)| (id.clone(), p.typed.clone())).collect();
        insert_companies(db, &place, &rows).await?;
        let added: Vec<AddedRecord> = batch.iter().map(|(p, id)| AddedRecord { id: id.clone(), fields: p.fields.clone() }).collect();
        set_added_state(db, &place, KIND, &added, &defs, owner.as_deref()).await?;
        for (p, id) in batch {
            let shared = madops_base::record::SharedState { owner_id: owner.clone(), fields: p.fields.clone(), ..empty_state() };
            log_company(&ctx, id, None, &CompanyState { typed: &p.typed, shared: &shared, version: 1, attached: None });
        }
    }

    for (p, id) in &to_update {
        let current = visible_company(&ctx, &place, id, VisibleOptions { lock: true, trash: false }).await?;
        let mut next = current.row.typed.clone();
        let given = |key: &str| p.given.get(key).filter(|v| !v.is_empty()).cloned();
        if let Some(name) = given("name") {
            next.name = name;
        }
        if let Some(phone) = given("phone") {
            next.phone = Some(checked_phone(&phone, "phone", Some(&country))?);
        }
        if let Some(email) = given("email") {
            next.email = Some(checked_email(&email, "email")?);
        }
        if let Some(city) = given("city") {
            next.city = text(Some(&city));
        }
        if let Some(number) = given("taxNumber") {
            next.tax_number = text(Some(&number));
        }
        if let Some(domain) = given("domain") {
            next.domain = Some(checked_domain(&domain, "domain")?);
        }
        let mut shared = state_of(&current.record.shared());
        for (k, v) in &p.fields {
            shared.fields.insert(k.clone(), v.clone());
        }
        save_company(&ctx, db, &place, &current, &next, &shared, &defs).await?;
    }

    let added = to_add.len() as i64;
    let updated = to_update.len() as i64;
    let rejected = results.iter().filter(|r| r.outcome == "rejected").count() as i64;
    if added == 0 && updated == 0 {
        let rows: Vec<RowResult> = results.iter().map(|r| RowResult { row: r.row, reason: r.reason.clone() }).collect();
        return Err(nothing_imported(&file_name, &rows).into());
    }
    let id = new_id();
    let rejected_rows: Vec<RejectedRow> = results
        .iter()
        .filter(|r| r.outcome == "rejected")
        .map(|r| RejectedRow { row: r.row, reason: r.reason.clone(), cells: usize::try_from(r.row - 1).ok().and_then(|i| lines.get(i)).cloned().unwrap_or_default() })
        .collect();
    let files = files_of(&ctx)?;
    let rejected_file_id = add_rejected_file(
        &ctx,
        files.as_ref(),
        RejectedFile { owner_kind: IMPORT_OWNER, owner_id: &id, file_name: &file_name, header: &header, rows: &rejected_rows, reason_last: false },
    )
    .await?;
    let results_json = Value::Array(results.iter().map(Outcome::to_json).collect());
    let principal = &ctx.tenant.principal;
    db.query(
        "INSERT INTO company_imports (sub_account_id, account_id, id, file_name, status, rows, added, updated, rejected, results, created_by_kind, created_by_id, rejected_file_id, created_for, entry_id)
         VALUES ($1, $2, $3, $4, 'finished', $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        &[
            text_param(&place.sub_account_id),
            text_param(&place.account_id),
            text_param(&id),
            text_param(&file_name),
            Param::from(lines.len() as i64),
            Param::from(added),
            Param::from(updated),
            Param::from(rejected),
            text_param(&stringify(&results_json)),
            text_param(principal.kind.as_str()),
            text_param(&principal.id),
            Param::from(rejected_file_id.clone()),
            Param::from(acting_user(&ctx.tenant)),
            text_param(&ctx.activity.entry_id()),
        ],
    )
    .await?;
    let counts = json!({ "importId": id, "fileName": file_name, "rows": lines.len(), "added": added, "updated": updated, "rejected": rejected });
    ctx.activity.event(BusinessEventInput::new("companies.imported", json_object(&counts)));
    Ok(json!({
        "id": id,
        "status": "finished",
        "rows": lines.len(),
        "added": added,
        "updated": updated,
        "rejected": rejected,
        "rejectedFileId": rejected_file_id,
        "undone": false,
    }))
}

async fn import_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let job = one(
        db,
        &format!(
            "SELECT i.id, i.status, i.rows, i.added, i.updated, i.rejected, i.rejected_file_id, i.results,
                {IMPORT_UNDONE_SQL} AS undone
         FROM company_imports i WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.id = $3"
        ),
        &[text_param(&place.sub_account_id), text_param(&place.account_id), text_param(id)],
    )
    .await?;
    let Some(job) = job else { return Err(not_found().into()) };
    let mut out = json!({
        "id": job.string("id"),
        "status": job.string("status"),
        "rows": job.value("rows"),
        "added": job.value("added"),
        "updated": job.value("updated"),
        "rejected": job.value("rejected"),
        "rejectedFileId": job.value("rejected_file_id"),
        "undone": job.value("undone"),
    });
    if input.get("results") == Some(&Value::Bool(true)) {
        out["results"] = job.value("results");
    }
    Ok(out)
}

struct Counts<'a> {
    db: &'a Db,
    place: &'a Place,
    visibility: &'a RecordVisibility,
}

#[async_trait]
impl ContactCounts for Counts<'_> {
    async fn counts(&self, ids: &[String]) -> Result<HashMap<String, i64>, Error> {
        contact_counts(self.db, self.place, ids, self.visibility).await
    }
}

async fn export_start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let selection = input.get("selection").cloned().unwrap_or(Value::Null);
    let filter = selection.get("filter");
    let env = list_filter_env(db, &place, KIND, &ctx, ListFields { filter, ..ListFields::default() }).await?;
    let ids: Option<Vec<String>> = selection.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    check_fields(&env, filter, &[], &[], "selection.filter")?;
    check_operators(&env, filter, "selection.filter")?;
    let defs: Vec<&FieldDef> = env.defs.iter().filter(|d| d.deleted_at.is_none()).collect();
    let columns: Vec<String> = input.get("columns").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    for (i, column) in columns.iter().enumerate() {
        let known = EXPORT_STANDARD.contains(&column.as_str()) || defs.iter().any(|d| &d.key == column);
        if !known || env.hidden.contains(column) {
            return Err(invalid(format!("columns.{i}"), format!("There is no field \"{column}\".")).into());
        }
    }
    if ctx.not_by_a_person() && !ctx.approved {
        let options = QueryOptions { filter, ids: ids.clone(), path: Some("selection.filter".to_owned()), ..QueryOptions::default() };
        let found = query_records(db, &env, &ctx.visibility, &options).await?;
        return Err(needs_export_approval(found.ids.len(), "Company", "Companies"));
    }
    let chosen = match (&ids, filter) {
        (Some(ids), _) => Selection::Ids(ids.clone()),
        (None, Some(filter)) => Selection::Filter(filter),
        (None, None) => Selection::Ids(Vec::new()),
    };
    let counter = Counts { db, place: &place, visibility: &ctx.visibility };
    let exported = export_csv(
        db,
        &env,
        ExportCsv {
            columns: columns.clone(),
            selection: chosen,
            standard: EXPORT_STANDARD.iter().map(|s| (*s).to_owned()).collect(),
            dates: Vec::new(),
            names: None,
            contact_counts: Some(&counter),
            keep_ids: false,
        },
    )
    .await?;
    let id = new_id();
    let day: String = iso_ms(ctx.now()).chars().take(10).collect();
    let files = files_of(&ctx)?;
    let principal = &ctx.tenant.principal;
    let file = add_owned_file(
        db,
        &place,
        files.as_ref(),
        OwnedFile {
            owner_kind: EXPORT_OWNER,
            owner_id: &id,
            name: &format!("companies-export-{day}.csv"),
            content_type: "text/csv",
            content: &exported.csv,
            created_by: CreatedBy { kind: principal.kind.as_str().to_owned(), id: principal.id.clone() },
        },
    )
    .await?;
    db.query(
        "INSERT INTO company_exports (sub_account_id, account_id, id, status, count, columns, selection, file_id, created_by_kind, created_by_id, created_for)
         VALUES ($1, $2, $3, 'finished', $4, $5, $6, $7, $8, $9, $10)",
        &[
            text_param(&place.sub_account_id),
            text_param(&place.account_id),
            text_param(&id),
            Param::from(exported.count),
            text_param(&stringify(&json!(columns))),
            text_param(&stringify(&selection)),
            text_param(&file.id),
            text_param(principal.kind.as_str()),
            text_param(&principal.id),
            Param::from(acting_user(&ctx.tenant)),
        ],
    )
    .await?;
    let bytes = exported.csv.len();
    ctx.activity.change(ChangeLine::new(
        EXPORT_OWNER,
        &id,
        None,
        Some(json_object(&json!({ "count": exported.count, "columns": columns, "selection": selection, "fileId": file.id, "bytes": bytes }))),
        None,
        1,
    ));
    Ok(json!({ "id": id, "status": "finished", "count": exported.count, "fileId": file.id }))
}

async fn export_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    if !export_file_owner().can_open(&ctx, &place, id, None).await? {
        return Err(not_found().into());
    }
    let job = one(
        db,
        "SELECT id, status, count, file_id FROM company_exports WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text_param(&place.sub_account_id), text_param(&place.account_id), text_param(id)],
    )
    .await?;
    let Some(job) = job else { return Err(not_found().into()) };
    Ok(json!({ "id": job.string("id"), "status": job.string("status"), "count": job.value("count"), "fileId": job.value("file_id") }))
}

pub fn io_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "companies.import.start",
            title: "Import Companies from a CSV file",
            description: "Imports a CSV file, each column mapped to a standard field (name, domain, phone, email, city) or a custom field key, { newField: { name, type } } to add a custom field for it, or null to skip it. A row whose domain matches a Company updates it when updateExisting is on, and is rejected naming the clash otherwise. Every row gets a result, and rejected rows come back as a file. The import is one Activity log entry, undone in one step.",
            input: z::object([
                ("fileName", z::string().min(1).max(255)),
                ("contentBase64", z::string().max(140_000_000)),
                ("mapping", z::record(z::string(), z::union(vec![z::string(), z::object([("newField", z::object([("name", z::string()), ("type", z::string())]))]), z::null()]))),
                ("updateExisting", z::boolean().default(json!(false))),
                ("dateOrder", DATE_ORDER.clone()),
            ]),
            output: IMPORT_JOB.clone(),
            tables: vec!["company_imports", "records", "companies", "record_state", "custom_field_index", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "companies", action: RoleAction::Create },
            needs: vec![ToolNeed {
                action: RoleAction::Edit,
                module: None,
                for_: "updating existing Companies",
                when: Some(Arc::new(|input: &Value| input.get("updateExisting") == Some(&Value::Bool(true)))),
            }],
            examples: vec![json!({ "fileName": "companies.csv", "contentBase64": "bmFtZSxjaXR5Ck5vcnRod2luZCxQYXJpcwo=", "mapping": { "name": "name", "city": "city" } })],
            handler: handler(import_start),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.import.get",
            title: "Read a Company import's progress",
            description: "An import's status and counts; with results, a result per row (added, updated or rejected, with the reason).",
            input: z::object([("id", ID.clone()), ("results", z::query_boolean().optional())]),
            output: IMPORT_JOB.clone(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "companies", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID, "results": true })],
            handler: handler(import_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.export.start",
            title: "Export Companies to a CSV file",
            description: "Exports the chosen or filtered Companies with the chosen columns to a CSV file, opened through records.files.link. It leaves out Companies you may not see and fields your Role hides, and is logged as a bulk export with its count and selection. For agents, every bulk export needs a person's approval.",
            input: z::object([("selection", SELECTION.clone()), ("columns", z::array(z::string()).min(1).max(200))]),
            output: EXPORT_JOB.clone(),
            tables: vec!["company_exports", "owned_files"],
            action_class: ActionClass::Irreversible,
            permission: Permission { module: "companies", action: RoleAction::Export },
            sensitive: Some(Sensitivity { kind: SensitiveKind::BulkExport, applies_to: None, agents_only: false, agents_at_run_time: true }),
            examples: vec![json!({ "selection": { "filter": { "field": "city", "op": "is", "value": "Paris" } }, "columns": ["name", "domain"] })],
            handler: handler(export_start),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "companies.export.get",
            title: "Read a Company export's progress",
            description: "An export's status, count and file. Only whoever ran it, or an agent acting for the same User, may read it.",
            input: z::object([("id", ID.clone())]),
            output: EXPORT_JOB.clone(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "companies", action: RoleAction::View },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(export_get),
            ..Tool::default()
        }),
    ]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::node_base64;
use madops_base::json::iso_ms;
use madops_base::kit::require_turnstile;
use madops_base::params;
use madops_base::record::attachments::{CreatedBy, FileOwner, FilePut, OwnedFile, add_owned_file_as, link_record_file, owned_file_key, signature_scan};
use madops_base::record::fields::{LoadFields, load_fields};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, one, may_do, place_of, record_tool, rows, unseen_ids};
use madops_base::shared::form_fields::FormField;
use madops_base::shared::js;
use madops_base::shared::visitor_files::{VISITOR_FILE_BYTES, VISITOR_FILES_AT_ONCE, picture_or_pdf};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::deps::deps;
use crate::format::Problem;
use crate::forms::definition::{fields_of, map_to};
use crate::forms::store::{SUBMISSION_KIND, SUBMISSION_SELECT, SubmissionRow, UNPAID_SELECT, forms_of, public_form, reads_answers};
use crate::save::refuse;
use crate::store::MODULE;
use crate::tools::submit::{SPAM_PER_MINUTE, event, forms_entry, hidden_answers, live_definition, sha, turnstile};

const WAITS_MS: i64 = 22 * 60 * 60_000;
const FORM_BYTES_A_DAY: i64 = 2 * 1024 * 1024 * 1024;
const ADDRESS_BYTES_A_DAY: i64 = 500 * 1024 * 1024;

pub fn file_names(value: &Value) -> Option<Vec<&str>> {
    let items = value.as_array().filter(|items| !items.is_empty())?;
    items.iter().map(|item| item.get("id").and(item.get("name")).and_then(Value::as_str)).collect()
}

fn problem_of(name: &str, content: &[u8]) -> Option<String> {
    if content.is_empty() {
        Some(format!("{name} is empty."))
    } else if content.len() > VISITOR_FILE_BYTES {
        Some(format!("{name} is over 10 MB. Add a smaller one."))
    } else if picture_or_pdf(content).is_none() {
        Some(format!("{name} is not a picture or a PDF."))
    } else if signature_scan(content, name) == "infected" {
        Some(format!("{name} holds a virus, so it was not added."))
    } else {
        None
    }
}

fn too_many(message: &str) -> Error {
    ToolError::new(ErrorCode::QuotaExceeded, message).into()
}

async fn upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_turnstile(turnstile(&ctx), &ctx, "form_submit").await?;
    let deps = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let given = |key: &str| input[key].as_str().unwrap_or("");
    let row = public_form(db, &place, given("formId")).await?;
    let definition = live_definition(&row, deps.now())?;
    if !fields_of(&definition).iter().any(|f| f.kind == "file" && f.key == given("key")) {
        return Err(refuse(&[Problem::new("key", "This form asks for no file there.")]));
    }
    let name = js::trim(&given("name").replace(char::is_control, " ")).to_owned();
    let content = node_base64(given("contentBase64"));
    if let Some(problem) = problem_of(&name, &content) {
        return Err(refuse(&[Problem::new("contentBase64", problem)]));
    }
    let client = ctx.client_address.as_deref().filter(|a| !a.is_empty()).map(sha);
    let now = deps.now();
    let size = content.len() as i64;
    let counted = one(
        db,
        "SELECT count(*) FILTER (WHERE client_hash = $4 AND created_at > $5::timestamptz - interval '1 minute') AS burst,
                coalesce(sum(size) FILTER (WHERE client_hash = $4), 0)::bigint AS address, coalesce(sum(size), 0)::bigint AS form
           FROM sites_form_uploads WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND created_at > $6",
        params![&place.sub_account_id, &place.account_id, &row.id, client.clone(), iso_ms(now), iso_ms(now - WAITS_MS)],
    )
    .await?;
    let count = |key: &str| counted.as_ref().and_then(|c| c.i64(key)).unwrap_or(0);
    if count("burst") >= SPAM_PER_MINUTE * VISITOR_FILES_AT_ONCE as i64 {
        return Err(too_many("Too many files came from here at once. Try again in a minute."));
    }
    if count("address") + size > ADDRESS_BYTES_A_DAY || count("form") + size > FORM_BYTES_A_DAY {
        return Err(too_many("This form can take no more files today. Try again tomorrow."));
    }
    db.execute(
        "DELETE FROM sites_form_uploads WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND content IS NULL AND created_at <= $4",
        params![&place.sub_account_id, &place.account_id, &row.id, iso_ms(now - WAITS_MS)],
    )
    .await?;
    let id = new_id();
    let content_type = picture_or_pdf(&content).unwrap_or_default();
    db.execute(
        "INSERT INTO sites_form_uploads (sub_account_id, account_id, id, form_id, question, visitor, client_hash, file_name, content_type, size, content, created_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        params![&place.sub_account_id, &place.account_id, &id, &row.id, given("key"), &ctx.tenant.principal.id, client, &name, content_type, size, Param::bytea(&content), iso_ms(now)],
    )
    .await?;
    ctx.activity.event(event("sites.form.file-added", None, json!({ "formId": row.id, "uploadId": id })));
    Ok(json!({ "uploadId": id, "name": name, "contentType": content_type, "size": size }))
}

pub struct Added {
    key: String,
    id: String,
    upload: String,
    name: String,
    content_type: String,
    size: i64,
    field_id: Option<String>,
}

pub async fn claim(ctx: &Ctx, db: &Db, place: &Place, form_id: &str, fields: &[FormField], answers: &mut Map<String, Value>, now: i64) -> Result<Vec<Added>, Error> {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for field in fields.iter().filter(|f| f.kind == "file") {
        let Some(asked) = answers.get(&field.key).and_then(Value::as_array) else { continue };
        let asked: Vec<String> = asked.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        let mut found: HashMap<String, Row> = rows(
            db,
            "SELECT id, file_name, content_type, size FROM sites_form_uploads
              WHERE sub_account_id = $1 AND account_id = $2 AND form_id = $3 AND question = $4 AND visitor = $5 AND id::text = ANY ($6::text[]) AND content IS NOT NULL AND created_at > $7
                FOR UPDATE",
            params![&place.sub_account_id, &place.account_id, form_id, &field.key, &ctx.tenant.principal.id, asked.clone(), iso_ms(now - WAITS_MS)],
        )
        .await?
        .into_iter()
        .map(|r| (r.string("id"), r))
        .collect();
        let mut shown = Vec::new();
        for upload in &asked {
            let Some(row) = found.remove(upload) else {
                problems.push(Problem::new(format!("answers.{}", field.key), "A file here is no longer waiting. Remove it and add it again."));
                break;
            };
            let added = Added { key: field.key.clone(), id: new_id(), upload: upload.clone(), name: row.string("file_name"), content_type: row.string("content_type"), size: row.i64("size").unwrap_or(0), field_id: None };
            shown.push(json!({ "id": added.id, "name": added.name, "contentType": added.content_type, "size": added.size }));
            out.push(added);
        }
        answers.insert(field.key.clone(), Value::Array(shown));
    }
    if problems.is_empty() { Ok(out) } else { Err(refuse(&problems)) }
}

pub async fn fit_file_fields(db: &Db, place: &Place, fields: &[FormField], values: &mut Map<String, Value>, added: &mut [Added]) -> Result<Vec<Value>, Error> {
    let mut unused = Vec::new();
    let Some(custom) = values.get_mut("fields").and_then(Value::as_object_mut) else { return Ok(unused) };
    let holds: HashMap<String, String> = load_fields(db, place, Some("contact"), LoadFields::default()).await?.into_iter().filter(|d| d.type_ == "file").map(|d| (d.key, d.id)).collect();
    for field in fields {
        let Some(target) = map_to(field).and_then(|m| m.strip_prefix("contact.")).filter(|t| custom.contains_key(*t)) else { continue };
        match holds.get(target) {
            Some(id) if field.kind == "file" => added.iter_mut().filter(|a| a.key == field.key).for_each(|a| a.field_id = Some(id.clone())),
            None if field.kind != "file" => {}
            held => {
                let reason = if held.is_some() { "That field holds a file, not text." } else { "That field holds no files. They are with the Contact's files." };
                unused.push(json!({ "key": field.key, "field": target, "reason": reason }));
                custom.remove(target);
            }
        }
    }
    Ok(unused)
}

pub async fn keep(ctx: &Ctx, db: &Db, place: &Place, added: &[Added], submission_id: &str, contact_id: Option<&str>) -> Result<(), Error> {
    if added.is_empty() {
        return Ok(());
    }
    let store = ctx.services.seams().find::<dyn FilePut>().ok_or_else(|| Error::other("This server keeps no files."))?;
    let created_by = || CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() };
    for file in added {
        let upload = params![&place.sub_account_id, &place.account_id, &file.upload];
        let content = one(db, "SELECT content FROM sites_form_uploads WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", upload).await?.and_then(|r| r.get::<Option<Vec<u8>>>("content").ok().flatten()).unwrap_or_default();
        add_owned_file_as(
            db,
            place,
            store.as_ref(),
            file.id.clone(),
            OwnedFile { owner_kind: SUBMISSION_KIND, owner_id: submission_id, name: &file.name, content_type: &file.content_type, content: &content, created_by: created_by() },
        )
        .await?;
        if let Some(contact) = contact_id {
            let key = owned_file_key(place, SUBMISSION_KIND, submission_id, &file.id);
            let made = link_record_file(db, place, &file.id, &key, content.len(), contact, file.field_id.as_deref(), Some((SUBMISSION_KIND, submission_id)), &file.name, &file.content_type, created_by()).await?;
            let line = json!({ "id": file.id, "recordId": contact, "name": file.name, "contentType": file.content_type, "size": file.size, "folderId": null, "fieldId": file.field_id, "deletedAt": null, "noteId": null });
            changed(ctx, "file", &file.id, None, (&line, made.version));
        }
        db.execute("UPDATE sites_form_uploads SET content = NULL, file_name = '' WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", upload).await?;
    }
    Ok(())
}

struct SubmissionFiles;

#[async_trait]
impl FileOwner for SubmissionFiles {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, file_id: Option<&str>) -> Result<bool, Error> {
        let Some(file_id) = file_id else { return Ok(false) };
        Ok(self.opens(ctx, place, &[(owner_id.to_owned(), file_id.to_owned())]).await?.contains(file_id))
    }

    async fn opens(&self, ctx: &Ctx, place: &Place, files: &[(String, String)]) -> Result<HashSet<String>, Error> {
        let db = db_of(ctx)?;
        let named: Vec<&String> = files.iter().map(|(submission, _)| submission).collect();
        let of = "sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])";
        let found = rows(db, &format!("{SUBMISSION_SELECT} WHERE {of} UNION ALL {UNPAID_SELECT} AND {of}"), params![&place.sub_account_id, &place.account_id, Param::array(&named)]).await?;
        let found: Vec<SubmissionRow> = found.iter().map(SubmissionRow::from_row).collect();
        let unseen = unseen_ids(ctx, place, &found.iter().filter_map(|row| row.contact_id.clone()).collect::<Vec<_>>()).await?;
        let forms = forms_of(db, place, &found).await?;
        if ctx.tenant.principal.kind != PrincipalKind::Member && !reads_answers(ctx, place).await? {
            return Ok(HashSet::new());
        }
        let sites = may_do(ctx, place, MODULE, RoleAction::View).await?;
        let mut open = HashSet::new();
        for row in found.iter().filter(|row| row.contact_id.as_ref().map_or(sites, |contact| !unseen.contains(contact))) {
            let Some(form) = forms.get(&row.form_id) else { continue };
            let hidden = hidden_answers(ctx, form, row);
            let shown = row.answers.as_object().into_iter().flatten().filter(|(key, _)| !hidden.contains(*key)).filter_map(|(_, answer)| answer.as_array());
            open.extend(shown.flatten().filter_map(|file| file["id"].as_str()).map(str::to_owned));
        }
        Ok(files.iter().filter(|(_, file)| open.contains(file)).map(|(_, file)| file.clone()).collect())
    }
}

pub fn submission_files() -> (&'static str, Arc<dyn FileOwner>) {
    (SUBMISSION_KIND, Arc::new(SubmissionFiles))
}

pub fn upload_tool() -> Tool {
    record_tool(Tool {
        name: "sites.forms.upload",
        title: "Add a file to a form",
        description: "One file a visitor adds to a file field of a published form: a picture or a PDF told by its bytes, scanned, at most 10 MB. It waits, for a day at most, until sites.forms.submit names it by the uploadId answered here, in the same Visitor-Session: a file field's answer is a list of at most 5 of them. A form takes 2 GB of files a day, 500 MB from one address.",
        input: z::object([
            ("formId", ID.clone()),
            ("key", z::string().max(200)),
            ("name", z::string().trim().min(1).max(255)),
            ("contentBase64", z::string()),
        ]),
        output: z::object([("uploadId", ID.clone()), ("name", z::string()), ("contentType", z::string()), ("size", z::number().int())]),
        tables: vec!["sites_form_uploads"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A file the visitor added waits until they send the form, or a day."),
        permission: Permission { module: MODULE, action: RoleAction::Create },
        principals: vec![PrincipalKind::Visitor],
        visitor: Some(forms_entry("formId", Vec::new(), true)),
        examples: vec![json!({ "formId": EXAMPLE_ID, "key": "photos", "name": "roof.png", "contentBase64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=" })],
        handler: handler(upload),
        ..Tool::default()
    })
}

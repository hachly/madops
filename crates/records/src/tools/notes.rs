// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use madops_base::collate::locale_compare;
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::indexmap::IndexSet;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::kit::staff_mail::{MailReader, mail_input, mail_output, told, unseen, user_name, written};
use madops_base::kit::{fix_page, hide_secrets, reader_as};
use madops_base::record::kinds::record_page;
use madops_base::record::{
    ARRIVAL, ConversationRef, EXAMPLE_ID, FilterEnvOptions, ID, LoadFields, Place, QueryOptions, Reader, RecordInfo, TimelineSubject, VisibleOptions, changed, changed_keys, db_of, field_label, filter_env, hidden_files, hidden_keys,
    invalid, iso, left_out_words, list_param, load_fields, logged_seen, may_do, names_shown, not_found, one, place_of, query_records, record_tool, record_values, require_kind_right, rows, tags_by_ids, take_records, text,
    timeline_of, user_in_sub_account, user_sees_record, visible_record,
};
use madops_base::shared::email_layout::EmailBlock;
use madops_base::shared::js;
use madops_base::shared::words::words;
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::schemas::{TIMELINE_TYPES, attachment, note};
use crate::tools::files::{NewFile, check_size, files_of_notes, save_file};
use crate::types::Records;
use madops_base::ids::unique_of as unique;
use madops_base::json::text_of as str_of;

#[derive(Clone, Debug, PartialEq)]
pub struct NoteRow {
    pub id: String,
    pub body: String,
    pub mention_ids: Vec<String>,
    pub created_by_kind: String,
    pub created_by_id: String,
    pub created_at: String,
    pub deleted_at: Option<String>,
    pub version: i64,
    pub record_ids: Vec<String>,
}

const SELECT: &str = "SELECT n.id, n.body, n.mention_ids, n.created_by_kind, n.created_by_id, n.created_at, n.deleted_at, n.version,
  ARRAY(SELECT l.record_id::text FROM record_note_records l WHERE l.sub_account_id = n.sub_account_id AND l.account_id = n.account_id
        AND l.note_id = n.id ORDER BY l.record_id) AS record_ids
  FROM record_notes n";

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn to_note(row: &Row) -> NoteRow {
    NoteRow {
        id: row.string("id"),
        body: row.string("body"),
        mention_ids: strings(&row.value("mention_ids")),
        created_by_kind: row.string("created_by_kind"),
        created_by_id: row.string("created_by_id"),
        created_at: row.string("created_at"),
        deleted_at: iso(&row.value("deleted_at")),
        version: row.i64("version").unwrap_or(0),
        record_ids: strings(&row.value("record_ids")),
    }
}

pub async fn load_note(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<NoteRow>, Error> {
    let row = one(
        db,
        &format!("{SELECT} WHERE n.sub_account_id = $1 AND n.account_id = $2 AND n.id = $3 {}", if lock { "FOR UPDATE OF n" } else { "" }),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.as_ref().map(to_note))
}

fn created_by(note: &NoteRow) -> Value {
    json!({ "kind": note.created_by_kind, "id": note.created_by_id })
}

async fn note_out(db: &Db, place: &Place, note: &NoteRow, unnotified: Vec<Value>) -> Result<Value, Error> {
    let files = files_of_notes(db, place, std::slice::from_ref(&note.id)).await?;
    let attachments: Vec<Value> = files.iter().map(|f| json!({ "fileId": f.id, "name": f.name })).collect();
    Ok(json!({
        "id": note.id,
        "recordIds": note.record_ids,
        "body": note.body,
        "attachments": attachments,
        "mentionIds": note.mention_ids,
        "unnotified": unnotified,
        "version": note.version,
        "createdBy": created_by(note),
        "deletedAt": note.deleted_at,
    }))
}

fn note_snapshot(n: &NoteRow) -> Value {
    json!({ "id": n.id, "recordIds": n.record_ids, "body": n.body, "mentionIds": n.mention_ids, "createdBy": created_by(n), "deletedAt": n.deleted_at })
}

fn log(ctx: &Ctx, before: Option<&NoteRow>, after: &NoteRow) {
    let was = before.map(|b| (note_snapshot(b), b.version));
    changed(ctx, "note", &after.id, was.as_ref().map(|(v, n)| (v, *n)), (&note_snapshot(after), after.version));
}

async fn write_note(db: &Db, place: &Place, id: &str, body: Param, deleted_at: Param) -> Result<NoteRow, Error> {
    db.query(
        "UPDATE record_notes SET body = $4, deleted_at = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), body, deleted_at],
    )
    .await?;
    load_note(db, place, id, false).await?.ok_or_else(|| Error::other("a note went missing while it was written"))
}

async fn visible_note(ctx: &Ctx, place: &Place, id: &str, lock: bool) -> Result<(NoteRow, Vec<RecordInfo>), Error> {
    let note = match load_note(db_of(ctx)?, place, id, lock).await? {
        Some(note) if note.deleted_at.is_none() => note,
        _ => return Err(not_found().into()),
    };
    let mut records = Vec::new();
    for record_id in &note.record_ids {
        records.push(visible_record(ctx, place, record_id, VisibleOptions::default()).await?);
    }
    Ok((note, records))
}

async fn create(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let body = js::trim(str_of(&input, "body")).to_owned();
    let attachments: Vec<Value> = input.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
    if body.is_empty() && attachments.is_empty() {
        return Err(invalid("body", "The note is empty: write some text or attach a file.").into());
    }
    let mut contents = Vec::new();
    for (i, a) in attachments.iter().enumerate() {
        contents.push(check_size(str_of(a, "contentBase64"), &format!("attachments.{i}"))?);
    }
    let record_ids = strings(input.get("recordIds").unwrap_or(&Value::Null));
    let mut targets: Vec<RecordInfo> = Vec::new();
    take_records(db, &place, &record_ids, &[]).await?;
    for id in unique(&record_ids) {
        let record = visible_record(&ctx, &place, &id, VisibleOptions::default()).await?;
        require_kind_right(&ctx, &place, &record.kind, RoleAction::Edit, Some("notes"), Some(RoleAction::Create)).await?;
        targets.push(record);
    }
    let Some(first) = targets.first().cloned() else { return Err(invalid("recordIds", "Choose a Record.").into()) };
    let mut unnotified: Vec<Value> = Vec::new();
    let mut notified: Vec<String> = Vec::new();
    let mention_ids = unique(&strings(input.get("mentionIds").unwrap_or(&Value::Null)));
    for user_id in &mention_ids {
        let user = user_in_sub_account(db, &place, user_id).await?;
        if !user.ok {
            unnotified.push(json!({ "userId": user_id, "reason": format!("{} cannot work in this Sub-account.", user.name) }));
            continue;
        }
        let mut sees = Vec::new();
        for r in &targets {
            sees.push(user_sees_record(db, &place, user_id, r.owner_id.as_deref(), &r.follower_ids).await?);
        }
        if !sees.iter().all(|s| *s) {
            unnotified.push(json!({ "userId": user_id, "reason": format!("{} cannot see this Record, so they were not notified.", user.name) }));
        } else {
            notified.push(user_id.clone());
        }
    }
    let id = new_id();
    db.query(
        "INSERT INTO record_notes (sub_account_id, account_id, id, body, mention_ids, created_by_kind, created_by_id, created_at)
         VALUES ($1, $2, $3, $4, $5::uuid[], $6, $7, coalesce($8::timestamptz, now()))",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&id),
            text(&body),
            Param::array(&mention_ids),
            text(ctx.tenant.principal.kind.as_str()),
            text(&ctx.tenant.principal.id),
            Param::from(input.get("at").and_then(Value::as_str).filter(|_| ctx.tenant.principal.kind == PrincipalKind::Import)),
        ],
    )
    .await?;
    let target_ids: Vec<String> = targets.iter().map(|r| r.id.clone()).collect();
    db.query(
        "INSERT INTO record_note_records (sub_account_id, account_id, note_id, record_id) SELECT $1, $2, $3, unnest($4::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), text(&id), Param::array(&target_ids)],
    )
    .await?;
    for (i, a) in attachments.iter().enumerate() {
        let content = contents.get(i).map_or(&[][..], Vec::as_slice);
        save_file(
            &records,
            db,
            &place,
            &ctx,
            &first,
            NewFile { name: str_of(a, "name"), content_type: str_of(a, "contentType"), content, folder_id: None, field_id: None, note_id: Some(id.clone()) },
        )
        .await?;
    }
    let note = load_note(db, &place, &id, false).await?.ok_or_else(|| Error::other("a new note came back empty"))?;
    log(&ctx, None, &note);
    for user_id in &notified {
        let mut data = Map::new();
        data.insert("userId".into(), json!(user_id));
        data.insert("noteId".into(), json!(id));
        data.insert("recordId".into(), json!(first.id));
        ctx.activity.event(BusinessEventInput { record_kind: Some(first.kind.clone()), record_id: Some(first.id.clone()), ..BusinessEventInput::new("records.note.mentioned", data) });
    }
    note_out(db, &place, &note, unnotified).await
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let (note, _) = visible_note(&ctx, &place, str_of(&input, "id"), false).await?;
    note_out(db_of(&ctx)?, &place, &note, Vec::new()).await
}

async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(&ctx)?;
    let user = Principal { kind: PrincipalKind::User, id: str_of(&input, "userId").to_owned(), on_behalf_of: None };
    let Some(reader) = reader_as(&ctx, user, "records.notes.get").await? else { return Ok(unseen(&input)) };
    if !may_do(&reader, &place, "notes", RoleAction::View).await? {
        return Ok(unseen(&input));
    }
    let (note, records) = match visible_note(&reader, &place, str_of(&input, "noteId"), false).await {
        Ok(seen) => seen,
        Err(Error::Tool(error)) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Forbidden) => return Ok(unseen(&input)),
        Err(error) => return Err(error),
    };
    let Some(record) = records.iter().find(|r| r.id == str_of(&input, "id")) else { return Ok(unseen(&input)) };
    let mail = MailReader::of(&input, ctx.now());
    let by = match note.created_by_kind.as_str() {
        "user" => user_name(db, &place.account_id, &note.created_by_id).await?,
        kind if kind.starts_with("workflow") => Some(mail.notice("workflow", &[])),
        _ => match input["by"].as_str() {
            Some(id) => user_name(db, &place.account_id, id).await?,
            None => None,
        },
    }
    .unwrap_or_else(|| words(&mail.language, "server.message.someone", &[]));
    let named = names_shown(&reader, &place, std::slice::from_ref(&record.id)).await?.get(&record.id).cloned().unwrap_or_default();
    let source = if named.is_empty() { mail.notice("note", &[]) } else { mail.notice("noteOn", &[("name", &named)]) };
    let body = written(&note.body);
    let mut blocks = vec![mail.teammate(&by, source, date_parse(&note.created_at).unwrap_or_else(|| ctx.now()))];
    if !body.is_empty() {
        blocks.push(EmailBlock::Message { text: body.clone(), label: None, quote: None, title: None });
    }
    let files = files_of_notes(db, &place, std::slice::from_ref(&note.id)).await?;
    let kept_from = hidden_files(&reader, &place, &files.iter().map(|f| f.id.clone()).collect::<Vec<_>>()).await?;
    blocks.extend(files.iter().filter(|f| !f.erased && !kept_from.contains(&f.id)).map(|f| mail.file(&f.content_type, &hide_secrets(&f.name), f.size as f64)));
    let page = record_page(&record.kind, &record.id).map(|(page, _)| fix_page(Some(place.sub_account_id.as_str()), &page));
    told(&mail.subject(&mail.notice("mentioned", &[("name", &by)]), &body), &body, &blocks, page, &mail.open(&record.kind))
}

fn version_of(input: &Value) -> Option<f64> {
    input.get("version").filter(|v| !v.is_null()).map(|v| v.as_f64().unwrap_or(f64::NAN))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (note, _) = visible_note(&ctx, &place, str_of(&input, "id"), true).await?;
    let body = js::trim(str_of(&input, "body")).to_owned();
    if body == note.body {
        let out = note_out(db, &place, &note, Vec::new()).await?;
        return Ok(kept(&ctx, out));
    }
    let version = version_of(&input);
    if version.is_none() && ctx.not_by_a_person() {
        return Err(invalid("version", format!("Read the note with records.notes.get and send its version ({} now), so a newer edit is not overwritten.", note.version)).into());
    }
    if let Some(version) = version {
        if note.version as f64 != version {
            return Err(invalid("version", format!("Someone saved a newer version of this note: \"{}\".", note.body)).into());
        }
    }
    if body.is_empty() && files_of_notes(db, &place, std::slice::from_ref(&note.id)).await?.is_empty() {
        return Err(invalid("body", "The note would be empty: write some text.").into());
    }
    let after = write_note(db, &place, &note.id, text(&body), Param::Null).await?;
    log(&ctx, Some(&note), &after);
    note_out(db, &place, &after, Vec::new()).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (note, _) = visible_note(&ctx, &place, str_of(&input, "id"), true).await?;
    let now = iso_ms(database_now(db).await?);
    let after = write_note(db, &place, &note.id, text(&note.body), text(now)).await?;
    log(&ctx, Some(&note), &after);
    note_out(db, &place, &after, Vec::new()).await
}

struct Entry {
    id: String,
    type_: &'static str,
    at: String,
    ref_id: Option<String>,
    field: Option<String>,
    summary: String,
}

fn timeline_type(name: &str) -> Option<&'static str> {
    TIMELINE_TYPES.iter().copied().find(|t| *t == name)
}

fn object_of(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

fn id_list(value: Option<&Value>) -> IndexSet<&str> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect()
}

fn slice_index(at: f64, len: usize) -> usize {
    let at = if at.is_nan() { 0.0 } else { at.trunc() };
    let len_f = len as f64;
    if at < 0.0 { (len_f + at).max(0.0) as usize } else { at.min(len_f) as usize }
}

struct TagChange {
    entry: String,
    line: String,
    at: String,
    id: String,
    added: bool,
}

async fn timeline(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let types: Vec<String> = match input.get("types") {
        Some(Value::Array(items)) => items.iter().map(|t| t.as_str().unwrap_or("").to_owned()).collect(),
        _ => TIMELINE_TYPES.iter().map(|t| (*t).to_owned()).collect(),
    };
    for (i, t) in types.iter().enumerate() {
        if timeline_type(t).is_none() {
            return Err(invalid(format!("types.{i}"), format!("\"{t}\" is not a timeline entry type. The types are: {}.", TIMELINE_TYPES.join(", "))).into());
        }
    }
    let has = |t: &str| types.iter().any(|x| x == t);
    let record = visible_record(&ctx, &place, str_of(&input, "recordId"), VisibleOptions::default()).await?;
    let mut entries: Vec<Entry> = Vec::new();
    if has("note") && may_do(&ctx, &place, "notes", RoleAction::View).await? {
        let notes = rows(
            db,
            &format!(
                "{SELECT} JOIN record_note_records x ON x.sub_account_id = n.sub_account_id AND x.account_id = n.account_id AND x.note_id = n.id
           WHERE n.sub_account_id = $1 AND n.account_id = $2 AND x.record_id = $3 AND n.deleted_at IS NULL"
            ),
            &[text(&place.sub_account_id), text(&place.account_id), text(&record.id)],
        )
        .await?;
        for n in notes.iter().map(to_note) {
            entries.push(Entry { id: format!("note:{}", n.id), type_: "note", at: n.created_at.clone(), ref_id: Some(n.id.clone()), field: None, summary: js::slice(&n.body, 0, Some(140)) });
        }
    }
    if has("document") {
        let files = rows(
            db,
            "SELECT id, name, created_at FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND deleted_at IS NULL AND note_id IS NULL",
            &[text(&place.sub_account_id), text(&place.account_id), text(&record.id)],
        )
        .await?;
        let hidden = hidden_files(&ctx, &place, &files.iter().map(|f| f.string("id")).collect::<Vec<_>>()).await?;
        for f in files.iter().filter(|f| !hidden.contains(&f.string("id"))) {
            let id = f.string("id");
            entries.push(Entry { id: format!("file:{id}"), type_: "document", at: f.string("created_at"), ref_id: Some(id), field: None, summary: f.string("name") });
        }
    }
    if has("task") {
        let env = filter_env(db, &place, "task", Reader::Context(&ctx), FilterEnvOptions::default()).await?;
        if env.table.is_some() {
            let filter = json!({ "field": "recordIds", "op": "is", "value": record.id });
            let sight = env.sight.as_ref();
            let options = QueryOptions {
                filter: Some(&filter),
                limit: Some(200),
                where_: sight.and_then(|s| s.where_.clone()),
                owned: sight.and_then(|s| s.owned.clone()),
                ..QueryOptions::default()
            };
            let found = query_records(db, &env, &ctx.visibility, &options).await?;
            let titles = record_values(db, &env, &found.ids, "title", "field").await?;
            let made = record_values(db, &env, &found.ids, "createdAt", "field").await?;
            for id in &found.ids {
                let at = match made.get(id) {
                    Some(Value::String(at)) => at.clone(),
                    _ => iso_ms(ctx.now()),
                };
                let summary = match titles.get(id) {
                    Some(Value::String(title)) => js::slice(title, 0, Some(140)),
                    _ => String::new(),
                };
                entries.push(Entry { id: format!("task:{id}"), type_: "task", at, ref_id: Some(id.clone()), field: None, summary });
            }
        }
    }
    if has("field-change") || has("tag") {
        let defs = load_fields(db, &place, Some(&record.kind), LoadFields { deleted: true, lock: false }).await?;
        let live: Vec<_> = defs.iter().filter(|d| d.deleted_at.is_none()).cloned().collect();
        let mut hidden: BTreeSet<String> = ctx.visibility.hidden_fields.iter().cloned().collect();
        hidden.extend(hidden_keys(&live, &ctx.visibility));
        let lines = rows(
            db,
            "SELECT l.entry_id, l.line, e.at, l.record_kind, l.before, l.after FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
           WHERE l.account_id = $2 AND l.sub_account_id = $1 AND l.record_id = $3 AND (l.before IS NOT NULL OR l.record_kind = 'arrival') AND l.after IS NOT NULL AND e.undo_of IS NULL AND NOT EXISTS (SELECT 1 FROM activity_log u WHERE u.account_id = e.account_id AND u.undo_of = e.id)",
            &[text(&place.sub_account_id), text(&place.account_id), text(&record.id)],
        )
        .await?;
        let mut tag_changes: Vec<TagChange> = Vec::new();
        for l in &lines {
            let before = object_of(Some(&l.value("before")));
            let after = object_of(Some(&l.value("after")));
            let entry_id = l.string("entry_id");
            let line = l.string("line");
            let at = l.string("at");
            if after.get("erased") == Some(&Value::Bool(true)) || before.get("erased") == Some(&Value::Bool(true)) {
                continue;
            }
            let shared = after.get("sharedState") == Some(&Value::Bool(true));
            if shared && has("tag") {
                let was = id_list(before.get("tagIds"));
                let now = id_list(after.get("tagIds"));
                for &id in &now {
                    if !was.contains(id) {
                        tag_changes.push(TagChange { entry: entry_id.clone(), line: line.clone(), at: at.clone(), id: id.to_owned(), added: true });
                    }
                }
                for &id in &was {
                    if !now.contains(id) {
                        tag_changes.push(TagChange { entry: entry_id.clone(), line: line.clone(), at: at.clone(), id: id.to_owned(), added: false });
                    }
                }
            }
            if !has("field-change") {
                continue;
            }
            if l.string("record_kind") == ARRIVAL {
                if let Some(note) = after.get("note").and_then(Value::as_str) {
                    entries.push(Entry { id: format!("arrival:{entry_id}:{line}"), type_: "field-change", at: at.clone(), ref_id: None, field: None, summary: note.to_owned() });
                }
                for (key, left_out) in object_of(after.get("fields")) {
                    if !hidden.contains(&key) {
                        entries.push(Entry { id: format!("arrival:{entry_id}:{line}:{key}"), type_: "field-change", at: at.clone(), ref_id: None, field: None, summary: js::slice(&left_out_words(&field_label(&defs, &key), &left_out), 0, Some(300)) });
                    }
                }
                continue;
            }
            let changed_keys = changed_keys(&l.value("before"), &l.value("after"), &defs);
            let snapshot: Map<String, Value> = changed_keys.iter().map(|key| (key.clone(), Value::Bool(true))).collect();
            let shown = logged_seen(Some(&record.kind), &Value::Object(snapshot), &hidden, &BTreeSet::new());
            for key in &changed_keys {
                if hidden.contains(key) || shown.get(key).is_none() {
                    continue;
                }
                entries.push(Entry { id: format!("change:{entry_id}:{line}:{key}"), type_: "field-change", at: at.clone(), ref_id: None, field: Some(key.clone()), summary: format!("{} changed", field_label(&defs, key)) });
            }
        }
        if !tag_changes.is_empty() {
            let ids = unique(&tag_changes.iter().map(|c| c.id.clone()).collect::<Vec<_>>());
            let names: HashMap<String, String> = tags_by_ids(db, &place, &ids, false).await?.into_iter().map(|tag| (tag.id, tag.name)).collect();
            for c in &tag_changes {
                let Some(name) = names.get(&c.id) else { continue };
                entries.push(Entry {
                    id: format!("tag:{}:{}:{}", c.entry, c.line, c.id),
                    type_: "tag",
                    at: c.at.clone(),
                    ref_id: Some(c.id.clone()),
                    field: None,
                    summary: format!("{}: {name}", if c.added { "Tag added" } else { "Tag removed" }),
                });
            }
        }
    }
    let links = rows(
        db,
        "SELECT conversation_id, message_ids FROM conversation_links WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(&record.id)],
    )
    .await?;
    let conversations: Vec<ConversationRef> = links
        .iter()
        .map(|l| ConversationRef {
            conversation_id: l.string("conversation_id"),
            message_ids: match l.value("message_ids") {
                Value::Array(items) => Some(items.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
                _ => None,
            },
        })
        .collect();
    let subject = TimelineSubject { record: record.clone(), types: types.clone(), conversations };
    for entry in timeline_of(&ctx, &place, &subject).await? {
        if let Some(type_) = timeline_type(&entry.type_) {
            if has(type_) {
                entries.push(Entry { id: entry.id, type_, at: entry.at, ref_id: entry.ref_id, field: entry.field, summary: entry.summary });
            }
        }
    }
    entries.sort_by(|a, b| locale_compare(&b.at, &a.at).then_with(|| locale_compare(&b.id, &a.id)));
    let offset = match input.get("cursor").and_then(Value::as_str) {
        Some(cursor) => {
            let n = js::number(cursor);
            if n.is_nan() { 0.0 } else { n }
        }
        None => 0.0,
    };
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0).max(1.0).min(200.0);
    let start = slice_index(offset, entries.len());
    let end = slice_index(offset + limit, entries.len());
    let page: Vec<Value> = entries
        .iter()
        .skip(start)
        .take(end.saturating_sub(start))
        .map(|e| json!({ "id": e.id, "type": e.type_, "at": e.at, "refId": e.ref_id, "field": e.field, "summary": e.summary }))
        .collect();
    let next = offset + limit;
    let cursor = if next < entries.len() as f64 { Value::String(js::number_string(next)) } else { Value::Null };
    Ok(json!({ "entries": page, "cursor": cursor }))
}

pub fn tools(records: &Arc<Records>) -> Vec<Tool> {
    let creating = records.clone();
    let create_tool = record_tool(Tool {
        name: "records.notes.create",
        title: "Add a note",
        description: "Use this to add a note to one or more Contacts or other Records (recordIds). Users it mentions (mentionIds, from users.list) get a Notification.",
        input: z::object([
            ("recordIds", z::array(ID.clone()).min(1)),
            ("body", z::string().default("")),
            ("attachments", z::array(attachment()).default(json!([]))),
            ("mentionIds", z::array(ID.clone()).default(json!([]))),
            ("at", z::bounded_instant().optional().describe("When it was written. Taken only from an import; any other note is written now.")),
        ]),
        output: note(),
        tables: vec!["record_notes", "record_note_records", "record_files", "record_file_blobs"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "notes", action: RoleAction::Create },
        examples: vec![json!({ "recordIds": [EXAMPLE_ID], "body": "Sent the quote." })],
        mcp_core: true,
        handler: handler(move |input, ctx| create(creating.clone(), input, ctx)),
        ..Tool::default()
    });

    let get_tool = record_tool(Tool {
        name: "records.notes.get",
        title: "Read a note",
        description: "A note in full, with its version, for editing it: its text, attachments and mentions, and the Records it is on. A note on a Record the caller does not see is not found.",
        input: z::object([("id", ID.clone())]),
        output: note(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "notes", action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });

    let describe_tool = record_tool(Tool {
        name: "records.notes.notification.describe",
        title: "Describe a note for a Notification's email",
        description: "For the Notifications mailer only: a note that mentions a User, as they may read it now: who wrote it, on which Record, its text and its files. A note that was deleted, or that they may not read, is answered as not seen.",
        input: mail_input(vec![("noteId", ID.clone())]),
        output: mail_output(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "notes", action: RoleAction::View },
        principals: vec![PrincipalKind::System],
        examples: vec![json!({ "userId": EXAMPLE_ID, "id": EXAMPLE_ID, "noteId": EXAMPLE_ID, "title": "You were mentioned", "timeZone": "America/New_York", "clock": "12h", "language": "en" })],
        handler: handler(describe),
        ..Tool::default()
    });

    let update_tool = record_tool(Tool {
        name: "records.notes.update",
        title: "Edit a note",
        description: "Changes the text of a note. Give the version you read (an assistant must) to be told, instead of overwriting it, when someone saved a newer one; a person without a version saves over it.",
        input: z::object([("id", ID.clone()), ("body", z::string()), ("version", z::big_whole_number().optional())]),
        output: note(),
        tables: vec!["record_notes"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "notes", action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "body": "Call on Monday", "version": 1 })],
        handler: handler(update),
        ..Tool::default()
    });

    let remove_tool = record_tool(Tool {
        name: "records.notes.delete",
        title: "Delete a note",
        description: "Moves a note to the trash, where it can be restored for 90 days with its attachments.",
        input: z::object([("id", ID.clone())]),
        output: note(),
        tables: vec!["record_notes"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "notes", action: RoleAction::Delete },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });

    let timeline_tool = record_tool(Tool {
        name: "records.timeline.list",
        title: "Read a Record's timeline",
        description: TIMELINE_DESCRIPTION,
        input: z::object([
            ("recordId", ID.clone()),
            ("types", list_param(z::string()).optional()),
            ("cursor", z::string().optional()),
            ("limit", z::whole_number().optional()),
        ]),
        output: z::object([
            (
                "entries",
                z::array(z::object([
                    ("id", z::string()),
                    ("type", z::enumeration(&TIMELINE_TYPES)),
                    ("at", z::bounded_instant()),
                    ("refId", ID.clone().nullable()),
                    ("field", z::string().nullable()),
                    ("summary", z::string()),
                ])),
            ),
            ("cursor", z::string().nullable()),
        ]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "recordId": EXAMPLE_ID, "types": ["note"] })],
        handler: handler(timeline),
        ..Tool::default()
    });

    vec![create_tool, get_tool, describe_tool, update_tool, remove_tool, timeline_tool]
}

const TIMELINE_DESCRIPTION: &str = "What happened on a Record, newest first: message, call, note, task, appointment, payment, document, field-change, review, review-request, link-click, page-view, opportunity, tag, form. Filter by types.";

pub async fn restore_note(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    let Some(before) = load_note(db, place, id, true).await? else { return Ok(0) };
    let after = match state {
        None => write_note(db, place, id, text(&before.body), text(iso_ms(database_now(db).await?))).await?,
        Some(state) => {
            let body = match state.get("body") {
                None | Some(Value::Null) => text(&before.body),
                Some(value) => Param::from_value(value),
            };
            write_note(db, place, id, body, state.get("deletedAt").map_or(Param::Null, Param::from_value)).await?
        }
    };
    Ok(after.version)
}

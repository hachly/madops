// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::identity::crypto::hmac_sha256;
use madops_base::kit::{read_claims, sign_claims, uuidv7};
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolNeed, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::common::{ID, actor, name_of};
use super::courses::{course_out, course_out_schema, is_member_page, lesson_from};
use crate::courses::{LESSON_KINDS, assignment, course_data, default_course, lesson_data, module_data, outline_of, quiz, release};
use crate::deps::{Deps, deps};
use crate::store::{Find, MEMBERSHIPS, NewObject, ObjectPatch, ObjectRow, config_copy, find_object, get_object, insert_object, log_object, patch_holds, update_object};
use crate::util::spread;
use crate::video::storage::{source_key, stream_prefix};
use crate::video::videos::{NewVideo, VideoPatch, insert_video, log_video, update_video, video_row};

fn reference() -> Schema {
    z::string().min(1).max(4_000)
}

fn key() -> Schema {
    z::string().min(1).max(100)
}

fn immediate() -> Value {
    json!({ "kind": "immediate" })
}

fn lesson_definition() -> Schema {
    z::object([
        ("key", key().optional()),
        ("name", z::string().max(200)),
        ("kind", z::enumeration(&LESSON_KINDS).default("text")),
        ("body", z::string().max(200_000).default("")),
        ("release", release().default(immediate())),
        ("quiz", quiz().nullable().default(Value::Null)),
        ("assignment", assignment().nullable().default(Value::Null)),
        ("video", z::object([("ref", reference()), ("name", z::string().max(200))]).nullable().default(Value::Null)),
        ("files", z::array(z::object([("ref", reference()), ("name", z::string().max(300))])).max(50).default(json!([]))),
        ("page", z::object([("ref", reference())]).nullable().default(Value::Null)),
    ])
}

fn certificate_design() -> Schema {
    z::object([
        ("styles", z::object([("tokens", z::record(z::string(), z::string()).default(json!({})))]).default(json!({ "tokens": {} }))),
        ("pages", z::array(z::object([("path", z::string().min(1).max(200)), ("document", z::record(z::string(), z::unknown()))])).min(1).max(20)),
    ])
}

fn certificate_definition() -> Schema {
    z::object([
        ("name", z::string().max(200)),
        ("title", z::string().max(200)),
        ("body", z::string().max(20_000).default("")),
        ("fallbacks", z::record(z::string().max(100), z::string().max(500)).default(json!({}))),
        ("expiresDays", z::number().int().min(1).max(36500).nullable().default(Value::Null)),
        ("reminderDays", z::number().int().min(1).max(365).nullable().default(Value::Null)),
        ("design", certificate_design().nullable().default(Value::Null)),
    ])
}

fn module_definition() -> Schema {
    z::object([("key", key().optional()), ("name", z::string().max(200)), ("release", release().default(immediate())), ("lessons", z::array(lesson_definition()).max(200).default(json!([])))])
}

pub fn course_definition() -> Schema {
    z::object([
        ("name", z::string().max(200)),
        ("description", z::string().max(10_000).default("")),
        ("coverUrl", z::string().max(2000).nullable().optional()),
        ("comments", z::boolean().default(true)),
        ("autoAdvance", z::boolean().default(true)),
        ("modules", z::array(module_definition()).max(100).default(json!([]))),
        ("certificate", certificate_definition().optional()),
    ])
}

fn not_copied_schema() -> Schema {
    z::object([("lesson", z::string()), ("what", z::enumeration(&["video", "file", "page", "certificate-design"])), ("name", z::string()), ("why", z::string())])
}

const DESIGN_READ: &str = "builder.projects.get";
const DESIGN_SAVE: [&str; 2] = ["builder.projects.create", "builder.projects.update"];
const NOT_HERE: &str = "It was not found here: references reach only the Account they were exported from.";
const OTHER_PLACE: &str = "It belongs to the Sub-account the course came from; add it here and pick it in the lesson.";

fn video_claims() -> Schema {
    z::object([
        ("p", z::literal("course-video")),
        ("a", z::uuid()),
        ("s", z::uuid()),
        ("v", z::uuid()),
        ("name", z::string()),
        ("contentType", z::string()),
        ("sizeBytes", z::number()),
        (
            "captions",
            z::array(z::object([
                ("language", z::string()),
                ("label", z::string()),
                ("status", z::enumeration(&["draft", "published"])),
                ("key", z::string()),
                ("version", z::number()),
                ("source", z::enumeration(&["upload", "generated"])),
            ])),
        ),
    ])
}

fn place_claims() -> Schema {
    z::object([("p", z::enumeration(&["course-file", "course-page"])), ("a", z::uuid()), ("s", z::uuid()), ("id", z::uuid())])
}

pub(crate) fn signing_key(key: &[u8]) -> Vec<u8> {
    hmac_sha256(key, b"memberships.course-copy")
}

struct Copying {
    not_copied: Vec<Value>,
    changed: bool,
}

impl Copying {
    fn log(&mut self, ctx: &Ctx, before: Option<&ObjectRow>, after: &ObjectRow) {
        log_object(ctx, before, after);
        self.changed = true;
    }

    fn skip(&mut self, lesson: &str, what: &str, name: &str, why: &str) {
        self.not_copied.push(json!({ "lesson": lesson, "what": what, "name": name, "why": why }));
    }
}

async fn export_certificate(ctx: &Ctx, db: &Db, place: &Place, template_id: Option<&str>) -> Result<Option<Value>, Error> {
    let Some(template_id) = template_id else { return Ok(None) };
    let Some(template) = find_object(db, place, "certificate-template", template_id, Find::default()).await? else { return Ok(None) };
    let d = &template.data;
    let mut design = Value::Null;
    if let Some(project_id) = d.get("projectId").and_then(Value::as_str) {
        if let Some(p) = ctx.tools().call(DESIGN_READ, json!({ "id": project_id })).await?.data() {
            if let Some(pages) = p.get("pages").and_then(Value::as_array).filter(|pages| !pages.is_empty()) {
                let tokens = p.get("styles").and_then(|s| s.get("tokens")).filter(|t| !t.is_null()).cloned().unwrap_or_else(|| json!({}));
                design = json!({ "styles": { "tokens": tokens }, "pages": pages.iter().map(|page| json!({ "path": page["path"], "document": page["document"] })).collect::<Vec<_>>() });
            }
        }
    }
    let or = |key: &str, fallback: Value| d.get(key).filter(|v| !v.is_null()).cloned().unwrap_or(fallback);
    Ok(Some(json!({
        "name": template.name,
        "title": or("title", json!(template.name)),
        "body": or("body", json!("")),
        "fallbacks": or("fallbacks", json!({})),
        "expiresDays": or("expiresDays", Value::Null),
        "reminderDays": or("reminderDays", Value::Null),
        "design": design,
    })))
}

async fn stale_pages(ctx: &Ctx, project_id: &str, pages: &[Value]) -> Result<Vec<String>, Error> {
    let project = ctx.tools().call(DESIGN_READ, json!({ "id": project_id })).await?;
    let Some(data) = project.data() else { return Ok(Vec::new()) };
    let keep: BTreeSet<&str> = pages.iter().filter_map(|p| p["path"].as_str()).collect();
    Ok(data.get("pages").and_then(Value::as_array).cloned().unwrap_or_default().iter().filter_map(|p| p["path"].as_str().map(str::to_owned)).filter(|path| !keep.contains(path.as_str())).collect())
}

async fn place_certificate(ctx: &Ctx, db: &Db, place: &Place, at_ms: i64, given: &Value, earlier: Option<&str>, copying: &mut Copying) -> Result<String, Error> {
    let name = name_of(given["name"].as_str().unwrap_or(""), "definition.certificate.name")?;
    let before = match earlier {
        None => None,
        Some(id) => find_object(db, place, "certificate-template", id, Find { lock: true, trash: false }).await?,
    };
    let mut project_id: Option<String> = before.as_ref().and_then(|b| b.data.get("projectId")).and_then(Value::as_str).map(str::to_owned);
    if given["design"].is_null() {
        project_id = None;
    } else {
        let styles = given["design"]["styles"].clone();
        let pages = given["design"]["pages"].as_array().cloned().unwrap_or_default();
        let saved = match &project_id {
            None => ctx.tools().call(DESIGN_SAVE[0], json!({ "name": name, "kind": "print", "styles": styles, "pages": pages })).await?,
            Some(id) => {
                let remove = stale_pages(ctx, id, &pages).await?;
                ctx.tools().call(DESIGN_SAVE[1], json!({ "id": id, "name": name, "styles": styles, "pages": pages, "removePages": remove })).await?
            }
        };
        match saved.into_result() {
            Ok(data) => project_id = data["id"].as_str().map(str::to_owned),
            Err(error) => {
                copying.skip(&name, "certificate-design", &name, &format!("Its print layout was not saved here ({}), so it prints in the default layout.", error.message));
                project_id = None;
            }
        }
    }
    let data = json!({
        "title": given["title"],
        "body": given["body"],
        "fallbacks": given["fallbacks"],
        "expiresDays": given["expiresDays"],
        "reminderDays": given["reminderDays"],
        "projectId": project_id,
    });
    let Some(before) = before else {
        let made = insert_object(db, place, at_ms, NewObject { name: Some(name), status: Some("live".to_owned()), ..NewObject::new("certificate-template", data) }).await?;
        copying.log(ctx, None, &made);
        return Ok(made.id);
    };
    let patch = ObjectPatch { name: Some(name), data: Some(data), ..ObjectPatch::default() };
    if !patch_holds(&before, &patch) {
        let after = update_object(db, place, &before, at_ms, patch).await?;
        copying.log(ctx, Some(&before), &after);
    }
    Ok(before.id)
}

async fn export_course(ctx: &Ctx, own: &Deps, id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let key = signing_key(&own.player_key);
    let course = get_object(db, &place, "course", id, Find::default()).await?;
    let outline = outline_of(db, &place, course.clone()).await?;
    let c = course_data(&course);
    let mut modules = Vec::new();
    for m in &outline.modules {
        let mut lessons = Vec::new();
        for l in outline.lessons.iter().filter(|x| x.parent_id.as_deref() == Some(m.id.as_str())) {
            let d = lesson_data(l);
            let mut video = Value::Null;
            if let Some(video_id) = d["videoId"].as_str() {
                if let Some(v) = video_row(db, &place, video_id, false, false).await? {
                    let claims = json!({
                        "p": "course-video",
                        "a": place.account_id,
                        "s": place.sub_account_id,
                        "v": v.id,
                        "name": v.name,
                        "contentType": v.content_type,
                        "sizeBytes": v.size_bytes.parse::<f64>().unwrap_or(0.0),
                        "captions": v.captions,
                    });
                    video = json!({ "ref": sign_claims(&key, &claims), "name": v.name });
                }
            }
            let mut files = Vec::new();
            for file_id in d["fileIds"].as_array().cloned().unwrap_or_default() {
                let Some(file) = ctx.tools().call("media.files.get", json!({ "id": file_id })).await?.data().cloned() else { continue };
                let claims = json!({ "p": "course-file", "a": place.account_id, "s": place.sub_account_id, "id": file_id });
                files.push(json!({ "ref": sign_claims(&key, &claims), "name": file.get("name").filter(|n| !n.is_null()).cloned().unwrap_or(json!("File")) }));
            }
            let page = match d["pageId"].as_str() {
                None => Value::Null,
                Some(page_id) => json!({ "ref": sign_claims(&key, &json!({ "p": "course-page", "a": place.account_id, "s": place.sub_account_id, "id": page_id })) }),
            };
            lessons.push(json!({
                "key": l.id,
                "name": l.name,
                "kind": d["kind"],
                "body": d["body"],
                "release": d["release"],
                "quiz": d["quiz"],
                "assignment": d["assignment"],
                "video": video,
                "files": files,
                "page": page,
            }));
        }
        modules.push(json!({ "key": m.id, "name": m.name, "release": module_data(m)["release"], "lessons": lessons }));
    }
    let mut out = json!({ "name": course.name, "description": c["description"], "coverUrl": c["coverUrl"], "comments": c["comments"], "autoAdvance": c["autoAdvance"], "modules": modules });
    if let Some(certificate) = export_certificate(ctx, db, &place, c["certificateTemplateId"].as_str()).await? {
        out["certificate"] = certificate;
    }
    Ok(out)
}

async fn place_video(ctx: &Ctx, own: &Deps, db: &Db, place: &Place, given: &str, known: &mut Map<String, Value>, copying: &mut Copying) -> Result<Result<String, String>, Error> {
    let parsed = read_claims(&signing_key(&own.player_key), given).and_then(|claims| video_claims().parse(&claims).ok());
    let Some(c) = parsed.filter(|c| c["a"].as_str() == Some(place.account_id.as_str())) else { return Ok(Err(NOT_HERE.to_owned())) };
    let from_sub = c["s"].as_str().unwrap_or("").to_owned();
    let from_video = c["v"].as_str().unwrap_or("").to_owned();
    let from = format!("{from_sub}:{from_video}");
    if let Some(before) = known.get(&from).and_then(Value::as_str).map(str::to_owned) {
        if video_row(db, place, &before, false, false).await?.is_some() {
            return Ok(Ok(before));
        }
    }
    if from_sub == place.sub_account_id {
        return Ok(if video_row(db, place, &from_video, false, false).await?.is_some() { Ok(from_video) } else { Err("The video was deleted.".to_owned()) });
    }
    let Some(upload) = own.store.get(&source_key(&from_sub, &from_video)).await? else { return Ok(Err("The video was deleted where it came from.".to_owned())) };
    let id = uuidv7();
    let content_type = c["contentType"].as_str().unwrap_or("").to_owned();
    let made = insert_video(
        db,
        place,
        ctx.now(),
        NewVideo { id: id.clone(), name: c["name"].as_str().unwrap_or("").to_owned(), content_type: content_type.clone(), size_bytes: upload.len() as i64, uploaded_by: actor(ctx) },
    )
    .await?;
    own.store.put(&source_key(&place.sub_account_id, &id), &upload, &content_type).await?;
    let mut captions = Vec::new();
    for caption in c["captions"].as_array().cloned().unwrap_or_default() {
        let caption_key = caption["key"].as_str().unwrap_or("");
        let Some(text) = own.store.get(&format!("{}{caption_key}", stream_prefix(&from_sub, &from_video))).await? else { continue };
        own.store.put(&format!("{}{caption_key}", stream_prefix(&place.sub_account_id, &id)), &text, "text/vtt").await?;
        captions.push(caption);
    }
    let after = if captions.is_empty() { made } else { update_video(db, place, &id, ctx.now(), VideoPatch { captions: Some(json!(captions)), ..VideoPatch::default() }).await? };
    log_video(ctx, None, &after);
    known.insert(from, json!(id));
    copying.changed = true;
    Ok(Ok(id))
}

fn placed_here(own: &Deps, place: &Place, given: &str, kind: &str) -> Result<String, String> {
    let parsed = read_claims(&signing_key(&own.player_key), given).and_then(|claims| place_claims().parse(&claims).ok());
    let Some(c) = parsed.filter(|c| c["p"].as_str() == Some(kind) && c["a"].as_str() == Some(place.account_id.as_str())) else { return Err(NOT_HERE.to_owned()) };
    if c["s"].as_str() == Some(place.sub_account_id.as_str()) { Ok(c["id"].as_str().unwrap_or("").to_owned()) } else { Err(OTHER_PLACE.to_owned()) }
}

fn release_here(rule: &Value, path: &str, parts: &Map<String, Value>) -> Result<Value, Error> {
    if rule["kind"] != "after-lesson" {
        return Ok(rule.clone());
    }
    let Some(lesson_id) = rule["lessonId"].as_str().and_then(|k| parts.get(k)) else {
        return Err(invalid(path, "A lesson can wait only for an earlier lesson of the course, named by its key.").into());
    };
    Ok(spread(rule, &json!({ "lessonId": lesson_id })))
}

struct CopiedCourse {
    outline: crate::courses::Outline,
    not_copied: Vec<Value>,
    parts: Map<String, Value>,
    changed: bool,
}

async fn copy_course(ctx: &Ctx, own: &Deps, definition: &Value, name: Option<String>, into: Option<&str>, certificate_template_id: Option<Value>) -> Result<CopiedCourse, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let mut copying = Copying { not_copied: Vec::new(), changed: false };
    let path = if name.is_none() { "definition.name" } else { "name" };
    let name = name_of(name.as_deref().unwrap_or(definition["name"].as_str().unwrap_or("")), path)?;
    let mut course: ObjectRow;
    let mut was_parts: Option<Map<String, Value>> = None;
    let mut was_videos = Map::new();
    let mut was_certificate: Option<String> = None;
    match into {
        None => {
            let mut data = default_course();
            data["description"] = definition["description"].clone();
            data["coverUrl"] = definition["coverUrl"].clone();
            data["comments"] = definition["comments"].clone();
            data["autoAdvance"] = definition["autoAdvance"].clone();
            course = insert_object(db, &place, at_ms, NewObject { name: Some(name.clone()), status: Some("draft".to_owned()), ..NewObject::new("course", data) }).await?;
        }
        Some(into) => {
            course = get_object(db, &place, "course", into, Find { lock: true, trash: false }).await?;
            was_parts = Some(course.data.get("copyParts").and_then(Value::as_object).cloned().unwrap_or_default());
            was_videos = course.data.get("copyVideos").and_then(Value::as_object).cloned().unwrap_or_default();
            was_certificate = course.data.get("copyCertificate").and_then(Value::as_str).map(str::to_owned);
        }
    }
    let mut parts = Map::new();
    let mut videos = was_videos.clone();
    let outline = outline_of(db, &place, course.clone()).await?;
    let existing_modules: BTreeMap<String, ObjectRow> = outline.modules.iter().map(|m| (m.id.clone(), m.clone())).collect();
    let existing_lessons: BTreeMap<String, ObjectRow> = outline.lessons.iter().map(|l| (l.id.clone(), l.clone())).collect();
    let mut kept_ids = BTreeSet::new();
    let before_of = |key: &str, existing: &BTreeMap<String, ObjectRow>| -> Option<ObjectRow> { was_parts.as_ref().and_then(|p| p.get(key)).and_then(Value::as_str).and_then(|id| existing.get(id)).cloned() };
    for (i, m) in definition["modules"].as_array().cloned().unwrap_or_default().iter().enumerate() {
        let path = format!("definition.modules.{i}");
        let module_key = m.get("key").and_then(Value::as_str).map_or_else(|| format!("module-{i}"), str::to_owned);
        let data = json!({ "release": release_here(&m["release"], &format!("{path}.release"), &parts)? });
        let module_name = name_of(m["name"].as_str().unwrap_or(""), &format!("{path}.name"))?;
        let module_row = match before_of(&module_key, &existing_modules) {
            None => {
                let made = insert_object(
                    db,
                    &place,
                    at_ms,
                    NewObject { parent_id: Some(course.id.clone()), position: Some(i as i64), status: Some("live".to_owned()), name: Some(module_name), ..NewObject::new("module", data) },
                )
                .await?;
                copying.log(ctx, None, &made);
                made
            }
            Some(row) => {
                let patch = ObjectPatch { name: Some(module_name), position: Some(i as i64), data: Some(spread(&module_data(&row), &data)), ..ObjectPatch::default() };
                if patch_holds(&row, &patch) {
                    row
                } else {
                    let after = update_object(db, &place, &row, at_ms, patch).await?;
                    copying.log(ctx, Some(&row), &after);
                    after
                }
            }
        };
        kept_ids.insert(module_row.id.clone());
        parts.insert(module_key, json!(module_row.id));
        for (j, l) in m["lessons"].as_array().cloned().unwrap_or_default().iter().enumerate() {
            let lpath = format!("{path}.lessons.{j}");
            let lesson_key = l.get("key").and_then(Value::as_str).map_or_else(|| format!("lesson-{i}-{j}"), str::to_owned);
            let lesson_name = name_of(l["name"].as_str().unwrap_or(""), &format!("{lpath}.name"))?;
            let mut video_id = Value::Null;
            if !l["video"].is_null() {
                match place_video(ctx, own, db, &place, l["video"]["ref"].as_str().unwrap_or(""), &mut videos, &mut copying).await? {
                    Ok(id) => video_id = json!(id),
                    Err(why) => copying.skip(&lesson_name, "video", l["video"]["name"].as_str().unwrap_or(""), &why),
                }
            }
            let mut file_ids = Vec::new();
            for f in l["files"].as_array().cloned().unwrap_or_default() {
                let placed = placed_here(own, &place, f["ref"].as_str().unwrap_or(""), "course-file");
                match placed {
                    Ok(id) if ctx.tools().call("media.files.get", json!({ "id": id })).await?.ok() => file_ids.push(json!(id)),
                    Ok(_) => copying.skip(&lesson_name, "file", f["name"].as_str().unwrap_or(""), "The file was deleted."),
                    Err(why) => copying.skip(&lesson_name, "file", f["name"].as_str().unwrap_or(""), &why),
                }
            }
            let mut page_id = Value::Null;
            if !l["page"].is_null() {
                match placed_here(own, &place, l["page"]["ref"].as_str().unwrap_or(""), "course-page") {
                    Ok(id) if is_member_page(db, &place, &id).await? => page_id = json!(id),
                    Ok(_) => copying.skip(&lesson_name, "page", &lesson_name, "The member page was deleted."),
                    Err(why) => copying.skip(&lesson_name, "page", &lesson_name, &why),
                }
            }
            let content = json!({
                "kind": l["kind"],
                "body": l["body"],
                "videoId": video_id,
                "fileIds": file_ids,
                "pageId": page_id,
                "release": release_here(&l["release"], &format!("{lpath}.release"), &parts)?,
                "quiz": l["quiz"],
                "assignment": l["assignment"],
            });
            let lesson_row = match before_of(&lesson_key, &existing_lessons) {
                None => {
                    let made = insert_object(
                        db,
                        &place,
                        at_ms,
                        NewObject {
                            parent_id: Some(module_row.id.clone()),
                            position: Some(j as i64),
                            status: Some("live".to_owned()),
                            name: Some(lesson_name),
                            ..NewObject::new("lesson", lesson_from(&content, None))
                        },
                    )
                    .await?;
                    copying.log(ctx, None, &made);
                    made
                }
                Some(row) => {
                    let patch = ObjectPatch {
                        parent_id: Some(Some(module_row.id.clone())),
                        position: Some(j as i64),
                        name: Some(lesson_name),
                        data: Some(lesson_from(&content, Some(&lesson_data(&row)))),
                        ..ObjectPatch::default()
                    };
                    if patch_holds(&row, &patch) {
                        row
                    } else {
                        let after = update_object(db, &place, &row, at_ms, patch).await?;
                        copying.log(ctx, Some(&row), &after);
                        after
                    }
                }
            };
            kept_ids.insert(lesson_row.id.clone());
            parts.insert(lesson_key, json!(lesson_row.id));
        }
    }
    for row in outline.lessons.iter().chain(outline.modules.iter()) {
        if kept_ids.contains(&row.id) {
            continue;
        }
        let gone = update_object(db, &place, row, at_ms, ObjectPatch { deleted_at: Some(Some(at_ms)), ..ObjectPatch::default() }).await?;
        copying.log(ctx, Some(row), &gone);
    }
    let mut certificate = Map::new();
    if let Some(template) = certificate_template_id {
        certificate.insert("certificateTemplateId".to_owned(), template);
    } else if let Some(given) = definition.get("certificate") {
        let id = place_certificate(ctx, db, &place, at_ms, given, was_certificate.as_deref(), &mut copying).await?;
        certificate.insert("certificateTemplateId".to_owned(), json!(id));
        certificate.insert("copyCertificate".to_owned(), json!(id));
    } else if was_certificate.is_some() && course_data(&course)["certificateTemplateId"].as_str() == was_certificate.as_deref() {
        certificate.insert("certificateTemplateId".to_owned(), Value::Null);
    }
    let mut data = spread(&course.data, &json!({ "description": definition["description"], "coverUrl": definition["coverUrl"], "comments": definition["comments"], "autoAdvance": definition["autoAdvance"], "copyParts": parts, "copyVideos": videos }));
    data = spread(&data, &Value::Object(certificate));
    let patch = ObjectPatch { name: Some(name), data: Some(data), ..ObjectPatch::default() };
    if !patch_holds(&course, &patch) {
        let after = update_object(db, &place, &course, at_ms, patch).await?;
        copying.log(ctx, if into.is_none() { None } else { Some(&course) }, &after);
        course = after;
    } else if into.is_none() {
        copying.log(ctx, None, &course);
    }
    Ok(CopiedCourse { outline: outline_of(db, &place, course).await?, not_copied: copying.not_copied, parts, changed: copying.changed })
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let own = deps(&ctx)?;
    let id = input["id"].as_str().unwrap_or("").to_owned();
    let definition = export_course(&ctx, &own, &id).await?;
    Ok(json!({ "id": id, "definition": definition }))
}

async fn copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input.get("id").and_then(Value::as_str).map(str::to_owned);
    if id.is_none() == input.get("definition").is_none() {
        return Err(invalid(if id.is_none() { "definition" } else { "id" }, "Name the course to copy (id) or give its definition, not both.").into());
    }
    let own = deps(&ctx)?;
    let source = match &id {
        None => None,
        Some(id) => Some(get_object(db_of(&ctx)?, &place_of(&ctx.tenant)?, "course", id, Find::default()).await?),
    };
    let definition = match input.get("definition") {
        Some(d) => d.clone(),
        None => export_course(&ctx, &own, id.as_deref().unwrap_or("")).await?,
    };
    let name = match input.get("name").and_then(Value::as_str) {
        Some(n) => Some(n.to_owned()),
        None => id.as_ref().map(|_| format!("{} (copy)", definition["name"].as_str().unwrap_or(""))),
    };
    let template = source.as_ref().map(|s| course_data(s)["certificateTemplateId"].clone());
    let made = copy_course(&ctx, &own, &definition, name, input.get("into").and_then(Value::as_str), template).await?;
    let mut out = course_out(&made.outline);
    out["notCopied"] = json!(made.not_copied);
    out["parts"] = Value::Object(made.parts);
    Ok(if made.changed { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    let export_tool = record_tool(Tool {
        name: "memberships.courses.export",
        title: "Export a course",
        description: "A course as Snapshots carry it: its options, modules and lessons with their text, schedule, quizzes and assignments, and references to its videos, files and builder pages that only a copy within this Account can follow, and the certificate it issues on completion (its template's words, expiry and reminder, and its print layout), absent when it issues none. Never its Members, entitlements, progress, issued certificates or comments. memberships.courses.copy makes a course from it.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("definition", course_definition())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: config_copy(),
        includes: vec!["media.files.get", DESIGN_READ],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(export),
        ..Tool::default()
    });
    let copy_tool = record_tool(Tool {
        name: "memberships.courses.copy",
        title: "Copy a course",
        description: "Makes a course here as a private draft: a copy of one of this Sub-account's courses (id), or from a definition memberships.courses.export answered (a Snapshot's), with its modules, lessons, content, schedule and options. A video from another Sub-account of the same Account is copied as a new video, which processes again; a file or builder page from another Sub-account is not copied, and notCopied lists what was left out and why. A copy of a course here issues the same certificate; a definition's certificate is made here as a certificate template with its print layout. Never Members, entitlements, progress, issued certificates or comments. With into, the definition replaces that course's modules and lessons instead (a Snapshot applied again): parts it copied before change in place, so Members' progress on them stays, the certificate an earlier copy made is changed in place, and the course keeps its status; that needs edit in Memberships, as memberships.courses.update does. Undo takes the copy away.",
        input: z::object([("id", ID.clone().optional()), ("definition", course_definition().optional()), ("name", z::string().max(200).optional()), ("into", ID.clone().optional())]),
        output: course_out_schema().extend([("notCopied", z::array(not_copied_schema())), ("parts", z::record(z::string(), ID.clone()))]),
        tables: vec!["membership_objects", "membership_videos"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        needs: vec![ToolNeed { action: RoleAction::Edit, module: None, for_: "changing a course (into)", when: Some(Arc::new(|input: &Value| input.get("into").is_some())) }],
        copy: config_copy(),
        includes: [["media.files.get", DESIGN_READ].as_slice(), DESIGN_SAVE.as_slice()].concat(),
        examples: vec![
            json!({ "id": EXAMPLE_ID }),
            json!({ "definition": { "name": "Yoga basics", "modules": [{ "name": "Start here", "lessons": [{ "name": "Welcome", "kind": "text", "body": "Hello" }] }] } }),
        ],
        handler: handler(copy),
        ..Tool::default()
    });
    vec![export_tool, copy_tool]
}

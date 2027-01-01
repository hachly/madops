// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::same_value;
use madops_base::kit::at_account_price;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, names_shown, not_found, one, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, CostEstimate, RoleAction, Spends, Tool, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{ID, instant, name_of, require_contacts, visible_contacts};
use super::covers::{cover_input, cover_out};
use super::learn::LESSONS_CHANGED;
use crate::access::{opened_for_each, opens};
use crate::courses::{LESSON_KINDS, Outline, assignment, check_waits_on_earlier, course_data, default_course, default_lesson, default_module, lesson_data, module_data, outline_of, quiz, quiz_input, quiz_key, release};
use crate::members::live_member;
use crate::progress::{ProgressWrite, lock_progress, log_progress, put_progress};
use crate::store::{Find, ListOptions, NewObject, ObjectPatch, ObjectRow, config_copy, find_object, get_object, insert_object, list_objects, log_object, member_data, patch_holds, update_object};
use crate::util::{event, iso, iso_value, spread};
use crate::store::permission;
use crate::util::given_or;
use crate::util::present_or;

pub fn lesson_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("moduleId", ID.clone()),
        ("name", z::string()),
        ("position", z::number().int()),
        ("kind", z::enumeration(&LESSON_KINDS)),
        ("body", z::string()),
        ("videoId", ID.clone().nullable()),
        ("fileIds", z::array(ID.clone())),
        ("pageId", ID.clone().nullable()),
        ("release", release()),
        ("quiz", quiz().nullable()),
        ("assignment", assignment().nullable()),
    ])
}

fn module_out_schema() -> Schema {
    z::object([("id", ID.clone()), ("name", z::string()), ("position", z::number().int()), ("release", release()), ("lessons", z::array(lesson_out_schema()))])
}

pub fn course_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("description", z::string()),
        ("coverUrl", cover_out()),
        ("status", z::enumeration(&["draft", "published"])),
        ("comments", z::boolean()),
        ("autoAdvance", z::boolean()),
        ("certificateTemplateId", ID.clone().nullable()),
        ("modules", z::array(module_out_schema())),
        ("lessonCount", z::number().int()),
        ("deletedAt", instant().nullable()),
        ("version", z::number().int()),
    ])
}

pub fn lesson_out(l: &ObjectRow) -> Value {
    let d = lesson_data(l);
    json!({
        "id": l.id,
        "moduleId": l.parent_id.clone().unwrap_or_default(),
        "name": l.name,
        "position": l.position,
        "kind": d["kind"],
        "body": d["body"],
        "videoId": d["videoId"],
        "fileIds": d["fileIds"],
        "pageId": d["pageId"],
        "release": d["release"],
        "quiz": d["quiz"],
        "assignment": d["assignment"],
    })
}

pub fn course_out(outline: &Outline) -> Value {
    let c = course_data(&outline.course);
    let modules: Vec<Value> = outline
        .modules
        .iter()
        .map(|m| {
            json!({
                "id": m.id,
                "name": m.name,
                "position": m.position,
                "release": module_data(m)["release"],
                "lessons": outline.lessons.iter().filter(|l| l.parent_id.as_deref() == Some(m.id.as_str())).map(lesson_out).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "id": outline.course.id,
        "name": outline.course.name,
        "description": c["description"],
        "coverUrl": c["coverUrl"],
        "status": if outline.course.status == "published" { "published" } else { "draft" },
        "comments": c["comments"],
        "autoAdvance": c["autoAdvance"],
        "certificateTemplateId": c["certificateTemplateId"],
        "modules": modules,
        "lessonCount": outline.lessons.len(),
        "deletedAt": iso_value(outline.course.deleted_at),
        "version": outline.course.version,
    })
}

fn lesson_input_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("name", z::string().max(200)),
        ("kind", z::enumeration(&LESSON_KINDS).optional()),
        ("body", z::string().max(200_000).optional()),
        ("videoId", ID.clone().nullable().optional()),
        ("fileIds", z::array(ID.clone()).max(50).optional()),
        ("pageId", ID.clone().nullable().optional()),
        ("release", release().optional()),
        ("quiz", quiz_input().nullable().optional()),
        ("assignment", assignment().nullable().optional()),
    ]
}

pub fn lesson_input() -> Schema {
    z::object(lesson_input_fields())
}

fn module_input() -> Schema {
    z::object([("name", z::string().max(200)), ("release", release().optional()), ("lessons", z::array(lesson_input()).max(200).optional())])
}

pub async fn is_member_page(db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    let page = one(
        db,
        "SELECT id FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = 'page' AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(page.is_some())
}

fn filled<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

pub async fn check_lesson_refs(ctx: &Ctx, db: &Db, place: &Place, input: &Value, path: &str) -> Result<(), Error> {
    if let Some(page_id) = filled(input, "pageId") {
        if !is_member_page(db, place, page_id).await? {
            return Err(invalid(format!("{path}.pageId"), "No such member page here: a page lesson shows a member page of this portal (memberships.pages.create makes one).").into());
        }
    }
    if let Some(video_id) = filled(input, "videoId") {
        let video = one(
            db,
            "SELECT id FROM membership_videos WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            &[text(&place.sub_account_id), text(&place.account_id), text(video_id)],
        )
        .await?;
        if video.is_none() {
            return Err(not_found().into());
        }
    }
    for file_id in input.get("fileIds").and_then(Value::as_array).cloned().unwrap_or_default() {
        if !ctx.tools().call("media.files.get", json!({ "id": file_id })).await?.ok() {
            return Err(not_found().into());
        }
    }
    Ok(())
}

pub fn lesson_from(input: &Value, base: Option<&Value>) -> Value {
    let fallback = default_lesson();
    let base = base.unwrap_or(&fallback);
    let quiz_changed = input.get("quiz").is_some_and(|q| !same_value(&quiz_key(q), &quiz_key(&base["quiz"])));
    let version = base["quizVersion"].as_f64().unwrap_or(1.0);
    let next_version = if quiz_changed { version + 1.0 } else { version };
    json!({
        "kind": given_or(input, "kind", base),
        "body": given_or(input, "body", base),
        "videoId": present_or(input, "videoId", base),
        "fileIds": given_or(input, "fileIds", base),
        "pageId": present_or(input, "pageId", base),
        "release": given_or(input, "release", base),
        "quiz": present_or(input, "quiz", base),
        "quizVersion": if next_version.fract() == 0.0 { json!(next_version as i64) } else { json!(next_version) },
        "assignment": present_or(input, "assignment", base),
    })
}

fn op_schema() -> Schema {
    let position = || z::number().int().min(0);
    z::discriminated_union(
        "op",
        vec![
            z::object([("op", z::literal("add-module")), ("name", z::string().max(200)), ("position", position().optional()), ("release", release().optional())]),
            z::object([("op", z::literal("update-module")), ("id", ID.clone()), ("name", z::string().max(200).optional()), ("position", position().optional()), ("release", release().optional())]),
            z::object([("op", z::literal("delete-module")), ("id", ID.clone())]),
            lesson_input().extend([("op", z::literal("add-lesson")), ("moduleId", ID.clone()), ("position", position().optional())]),
            lesson_input().partial().extend([("op", z::literal("update-lesson")), ("id", ID.clone())]),
            z::object([("op", z::literal("move-lesson")), ("id", ID.clone()), ("moduleId", ID.clone().optional()), ("position", position())]),
            z::object([("op", z::literal("duplicate-lesson")), ("id", ID.clone())]),
            z::object([("op", z::literal("delete-lesson")), ("id", ID.clone())]),
        ],
    )
}

async fn course_row(db: &Db, place: &Place, id: &str, options: Find) -> Result<ObjectRow, Error> {
    get_object(db, place, "course", id, options).await
}

async fn module_of_course(db: &Db, place: &Place, course_id: &str, id: &str, lock: bool) -> Result<ObjectRow, Error> {
    let m = get_object(db, place, "module", id, Find { lock, trash: false }).await?;
    if m.parent_id.as_deref() != Some(course_id) {
        return Err(not_found().into());
    }
    Ok(m)
}

async fn lesson_of_course(db: &Db, place: &Place, course_id: &str, id: &str, lock: bool) -> Result<ObjectRow, Error> {
    let l = get_object(db, place, "lesson", id, Find { lock, trash: false }).await?;
    let m = find_object(db, place, "module", l.parent_id.as_deref().unwrap_or(""), Find::default()).await?;
    if m.is_none_or(|m| m.parent_id.as_deref() != Some(course_id)) {
        return Err(not_found().into());
    }
    Ok(l)
}

async fn reorder(ctx: &Ctx, db: &Db, place: &Place, siblings: Vec<ObjectRow>, moved: ObjectRow, position: i64) -> Result<(), Error> {
    let mut others: Vec<ObjectRow> = siblings.into_iter().filter(|s| s.id != moved.id).collect();
    let at = position.clamp(0, others.len() as i64) as usize;
    others.insert(at, moved);
    for (i, s) in others.iter().enumerate() {
        let i = i as i64;
        if s.position == i {
            continue;
        }
        let after = update_object(db, place, s, ctx.now(), ObjectPatch { position: Some(i), ..ObjectPatch::default() }).await?;
        log_object(ctx, Some(s), &after);
    }
    Ok(())
}

async fn insert_live(db: &Db, place: &Place, at_ms: i64, kind: &'static str, parent: &str, position: i64, name: String, data: Value) -> Result<ObjectRow, Error> {
    insert_object(db, place, at_ms, NewObject { parent_id: Some(parent.to_owned()), position: Some(position), status: Some("live".to_owned()), name: Some(name), ..NewObject::new(kind, data) }).await
}

async fn make_course(ctx: &Ctx, input: &Value) -> Result<Outline, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let mut data = default_course();
    data["description"] = input.get("description").cloned().unwrap_or(json!(""));
    data["coverUrl"] = present_or(input, "coverUrl", &data);
    data["comments"] = input.get("comments").cloned().unwrap_or(json!(true));
    data["autoAdvance"] = input.get("autoAdvance").cloned().unwrap_or(json!(true));
    let course = insert_object(db, &place, at_ms, NewObject { name: Some(name_of(input["name"].as_str().unwrap_or(""), "name")?), status: Some("draft".to_owned()), ..NewObject::new("course", data) }).await?;
    log_object(ctx, None, &course);
    for (i, m) in input.get("modules").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
        let mut module_data_value = default_module();
        if let Some(rule) = m.get("release") {
            module_data_value["release"] = rule.clone();
        }
        let module = insert_live(db, &place, at_ms, "module", &course.id, i as i64, name_of(m["name"].as_str().unwrap_or(""), &format!("modules.{i}.name"))?, module_data_value).await?;
        log_object(ctx, None, &module);
        for (j, l) in m.get("lessons").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
            check_lesson_refs(ctx, db, &place, l, &format!("modules.{i}.lessons.{j}")).await?;
            let lesson = insert_live(db, &place, at_ms, "lesson", &module.id, j as i64, name_of(l["name"].as_str().unwrap_or(""), &format!("modules.{i}.lessons.{j}.name"))?, lesson_from(l, None)).await?;
            log_object(ctx, None, &lesson);
        }
    }
    outline_of(db, &place, course).await
}

const LEVELS: [&str; 3] = ["beginner", "intermediate", "advanced"];

fn generate_input() -> Schema {
    z::object([
        ("description", z::string().min(1).max(4_000)),
        ("lessons", z::number().int().min(1).max(30).optional()),
        ("level", z::enumeration(&LEVELS).optional()),
        ("language", z::string().max(35).optional()),
        ("quizzes", z::boolean().optional()),
    ])
}

fn generate_estimate() -> CostEstimate {
    CostEstimate { amount_micros: 60_000, currency: "USD".to_owned(), description: "One AI course draft: a few long replies, at most some cents".to_owned() }
}

const GENERATE_SYSTEM: &str = "You draft online courses for a business to edit before it publishes them. A lesson's body is the whole lesson as its student reads it, in plain paragraphs. A question's \"answer\" is the index of the right choice.";

fn language_of(input: &Value) -> Option<&str> {
    input.get("language").and_then(Value::as_str).filter(|l| !l.is_empty())
}

fn language_name(code: &str) -> String {
    madops_base::language_name("en", code, "none").unwrap_or_else(|| code.to_owned())
}

fn generate_brief(input: &Value) -> String {
    let lessons = input.get("lessons").and_then(Value::as_i64).unwrap_or(6);
    let level = input.get("level").and_then(Value::as_str).unwrap_or("beginner");
    let language = language_of(input).map(|l| format!(" in {}", language_name(l))).unwrap_or_default();
    let quizzes = if input.get("quizzes") == Some(&Value::Bool(false)) { ", with no quiz questions" } else { ", with a short quiz for each module" };
    format!("Draft a {level} course with {lessons} lessons{language}{quizzes}.\n\nWhat the course is about:\n{}", input["description"].as_str().unwrap_or(""))
}

static OUTLINE_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    let string = json!({ "type": "string" });
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["name", "description", "modules"],
        "properties": {
            "name": string,
            "description": string,
            "modules": {
                "type": "array",
                "minItems": 1,
                "maxItems": 30,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "lessons", "quiz"],
                    "properties": {
                        "name": string,
                        "lessons": { "type": "array", "minItems": 1, "maxItems": 50, "items": { "type": "object", "additionalProperties": false, "required": ["name", "body"], "properties": { "name": string, "body": string } } },
                        "quiz": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["questions"],
                            "properties": {
                                "questions": {
                                    "type": "array",
                                    "maxItems": 20,
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "required": ["text", "choices", "answer"],
                                        "properties": { "text": string, "choices": { "type": "array", "minItems": 3, "maxItems": 4, "items": string }, "answer": { "type": "integer", "minimum": 0, "maximum": 3 } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    })
});

fn drafted_schema() -> Schema {
    z::object([
        ("name", z::string().trim().min(1).max(200)),
        ("description", z::string().max(10_000).default("")),
        (
            "modules",
            z::array(z::object([
                ("name", z::string().trim().min(1).max(200)),
                ("lessons", z::array(z::object([("name", z::string().trim().min(1).max(200)), ("body", z::string().max(200_000).default(""))])).max(50).default(json!([]))),
                (
                    "quiz",
                    z::object([(
                        "questions",
                        z::array(z::object([
                            ("text", z::string().trim().min(1).max(2000)),
                            ("choices", z::array(z::string().trim().min(1).max(500)).min(2).max(10)),
                            ("answer", z::number().int().min(0).max(9)),
                        ]))
                        .max(20),
                    )])
                    .nullable()
                    .optional(),
                ),
            ]))
            .min(1)
            .max(30),
        ),
    ])
}

fn drafted_outline(text: &str) -> Option<Value> {
    let raw: Value = serde_json::from_str(text).ok()?;
    let parsed = drafted_schema().parse(&raw).ok()?;
    let modules: Vec<Value> = parsed["modules"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let questions: Vec<Value> = m
                .get("quiz")
                .and_then(|q| q.get("questions"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|q| q["answer"].as_f64().unwrap_or(0.0) < q["choices"].as_array().map_or(0, Vec::len) as f64)
                .enumerate()
                .map(|(k, q)| json!({ "id": format!("q{}", k + 1), "text": q["text"], "choices": q["choices"], "answer": q["answer"] }))
                .collect();
            let mut lessons: Vec<Value> = m["lessons"].as_array().cloned().unwrap_or_default().iter().map(|l| json!({ "name": l["name"], "kind": "text", "body": l["body"] })).collect();
            let name = m["name"].as_str().unwrap_or("");
            if !questions.is_empty() {
                lessons.push(json!({ "name": format!("{name}: quiz"), "kind": "quiz", "quiz": { "questions": questions, "passPercent": 80, "retakes": 2 } }));
            }
            json!({ "name": if name.is_empty() { format!("Module {}", i + 1) } else { name.to_owned() }, "lessons": lessons })
        })
        .collect();
    Some(json!({ "name": parsed["name"], "description": parsed["description"], "modules": modules }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(course_out(&make_course(&ctx, &input).await?))
}

async fn generate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let answer = ctx.tools().call("ai.text.draft", json!({ "action": "draft", "system": GENERATE_SYSTEM, "brief": generate_brief(&input), "responseSchema": *OUTLINE_SCHEMA })).await?.into_result()?;
    let Some(outline) = answer.get("suggestion").and_then(Value::as_str).and_then(drafted_outline) else {
        return Err(ToolError::new(ErrorCode::Internal, "AI could not draft a course just now. Nothing was saved; please try again in a moment.").into());
    };
    Ok(course_out(&make_course(&ctx, &outline).await?))
}

async fn generate_preview(input: Value, _ctx: Ctx) -> Result<Value, Error> {
    let lessons = input.get("lessons").and_then(Value::as_i64).unwrap_or(6);
    let level = input.get("level").and_then(Value::as_str).unwrap_or("beginner");
    let quizzes = input.get("quizzes") != Some(&Value::Bool(false));
    let outline = format!(
        "A private draft {level} course of {lessons} text lesson{}{}{}, on: {}",
        if lessons == 1 { "" } else { "s" },
        language_of(&input).map(|l| format!(" in {}", language_name(l))).unwrap_or_default(),
        if quizzes { ", with a short quiz for each module" } else { "" },
        js::trim(input["description"].as_str().unwrap_or(""))
    );
    let cost = generate_estimate();
    Ok(json!({
        "outline": outline,
        "lessons": lessons,
        "level": level,
        "language": input.get("language").cloned().unwrap_or(Value::Null),
        "quizzes": quizzes,
        "cost": { "amountMicros": cost.amount_micros, "currency": cost.currency, "description": cost.description },
        "charged": false,
    }))
}

async fn trash(ctx: &Ctx, db: &Db, place: &Place, row: &ObjectRow, at_ms: i64) -> Result<(), Error> {
    let after = update_object(db, place, row, at_ms, ObjectPatch { deleted_at: Some(Some(at_ms)), ..ObjectPatch::default() }).await?;
    log_object(ctx, Some(row), &after);
    Ok(())
}

fn lessons_changed(ctx: &Ctx, course_id: &str) {
    event(ctx, LESSONS_CHANGED, Some(("membership-course", course_id)), json!({ "courseId": course_id }));
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let mut course = course_row(db, &place, input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let was = course_data(&course);
    if let Some(template) = filled(&input, "certificateTemplateId") {
        get_object(db, &place, "certificate-template", template, Find::default()).await?;
    }
    let mut data = was.clone();
    data["description"] = given_or(&input, "description", &was);
    data["coverUrl"] = present_or(&input, "coverUrl", &was);
    data["comments"] = given_or(&input, "comments", &was);
    data["autoAdvance"] = given_or(&input, "autoAdvance", &was);
    data["certificateTemplateId"] = present_or(&input, "certificateTemplateId", &was);
    let mut patch = ObjectPatch { data: Some(data), ..ObjectPatch::default() };
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        patch.name = Some(name_of(name, "name")?);
    }
    if !patch_holds(&course, &patch) {
        let after = update_object(db, &place, &course, at_ms, patch).await?;
        log_object(&ctx, Some(&course), &after);
        course = after;
    }
    let operations = input.get("operations").and_then(Value::as_array).cloned().unwrap_or_default();
    for (i, op) in operations.iter().enumerate() {
        let path = format!("operations.{i}");
        let id = op.get("id").and_then(Value::as_str).unwrap_or("");
        let position = op.get("position").and_then(Value::as_i64);
        match op["op"].as_str().unwrap_or("") {
            "add-module" => {
                let siblings = list_objects(db, &place, "module", ListOptions::parents(vec![course.id.clone()])).await?;
                let mut module_value = default_module();
                if let Some(rule) = op.get("release") {
                    module_value["release"] = rule.clone();
                }
                let made = insert_live(db, &place, at_ms, "module", &course.id, siblings.len() as i64, name_of(op["name"].as_str().unwrap_or(""), &format!("{path}.name"))?, module_value).await?;
                log_object(&ctx, None, &made);
                if let Some(position) = position.filter(|p| *p < siblings.len() as i64) {
                    let mut all = siblings;
                    all.push(made.clone());
                    reorder(&ctx, db, &place, all, made, position).await?;
                }
            }
            "update-module" => {
                let before = module_of_course(db, &place, &course.id, id, true).await?;
                let mut mp = ObjectPatch::default();
                if let Some(name) = op.get("name").and_then(Value::as_str) {
                    mp.name = Some(name_of(name, &format!("{path}.name"))?);
                }
                if let Some(rule) = op.get("release") {
                    if let Some(problem) = check_waits_on_earlier(&outline_of(db, &place, course.clone()).await?, &before.id, rule) {
                        return Err(invalid(format!("{path}.release"), problem).into());
                    }
                    let mut next = module_data(&before);
                    next["release"] = rule.clone();
                    mp.data = Some(next);
                }
                if !patch_holds(&before, &mp) {
                    let after = update_object(db, &place, &before, at_ms, mp).await?;
                    log_object(&ctx, Some(&before), &after);
                }
                if let Some(position) = position.filter(|p| *p != before.position) {
                    let siblings = list_objects(db, &place, "module", ListOptions::parents(vec![course.id.clone()])).await?;
                    let moved = module_of_course(db, &place, &course.id, id, false).await?;
                    reorder(&ctx, db, &place, siblings, moved, position).await?;
                }
            }
            "delete-module" => {
                let before = module_of_course(db, &place, &course.id, id, true).await?;
                for l in list_objects(db, &place, "lesson", ListOptions::parents(vec![before.id.clone()])).await? {
                    trash(&ctx, db, &place, &l, at_ms).await?;
                }
                trash(&ctx, db, &place, &before, at_ms).await?;
            }
            "add-lesson" => {
                let module = module_of_course(db, &place, &course.id, op["moduleId"].as_str().unwrap_or(""), true).await?;
                check_lesson_refs(&ctx, db, &place, op, &path).await?;
                let siblings = list_objects(db, &place, "lesson", ListOptions::parents(vec![module.id.clone()])).await?;
                let made = insert_live(db, &place, at_ms, "lesson", &module.id, siblings.len() as i64, name_of(op["name"].as_str().unwrap_or(""), &format!("{path}.name"))?, lesson_from(op, None)).await?;
                log_object(&ctx, None, &made);
                if let Some(rule) = op.get("release").filter(|r| madops_base::js::truthy(r)) {
                    if let Some(problem) = check_waits_on_earlier(&outline_of(db, &place, course.clone()).await?, &made.id, rule) {
                        return Err(invalid(format!("{path}.release"), problem).into());
                    }
                }
                if let Some(position) = position.filter(|p| *p < siblings.len() as i64) {
                    let mut all = siblings;
                    all.push(made.clone());
                    reorder(&ctx, db, &place, all, made, position).await?;
                }
            }
            "update-lesson" => {
                let before = lesson_of_course(db, &place, &course.id, id, true).await?;
                check_lesson_refs(&ctx, db, &place, op, &path).await?;
                if let Some(rule) = op.get("release").filter(|r| madops_base::js::truthy(r)) {
                    if let Some(problem) = check_waits_on_earlier(&outline_of(db, &place, course.clone()).await?, &before.id, rule) {
                        return Err(invalid(format!("{path}.release"), problem).into());
                    }
                }
                let mut lp = ObjectPatch { data: Some(lesson_from(op, Some(&lesson_data(&before)))), ..ObjectPatch::default() };
                if let Some(name) = op.get("name").and_then(Value::as_str) {
                    lp.name = Some(name_of(name, &format!("{path}.name"))?);
                }
                if patch_holds(&before, &lp) {
                    continue;
                }
                let after = update_object(db, &place, &before, at_ms, lp).await?;
                log_object(&ctx, Some(&before), &after);
            }
            "move-lesson" => {
                let before = lesson_of_course(db, &place, &course.id, id, true).await?;
                let position = position.unwrap_or(0);
                let target = match op.get("moduleId").and_then(Value::as_str) {
                    None => before.parent_id.clone().unwrap_or_default(),
                    Some(module_id) => module_of_course(db, &place, &course.id, module_id, true).await?.id,
                };
                let moved = if Some(target.as_str()) != before.parent_id.as_deref() {
                    let after = update_object(db, &place, &before, at_ms, ObjectPatch { parent_id: Some(Some(target.clone())), position: Some(position), ..ObjectPatch::default() }).await?;
                    log_object(&ctx, Some(&before), &after);
                    after
                } else {
                    before
                };
                let siblings = list_objects(db, &place, "lesson", ListOptions::parents(vec![target])).await?;
                reorder(&ctx, db, &place, siblings, moved, position).await?;
            }
            "duplicate-lesson" => {
                let source = lesson_of_course(db, &place, &course.id, id, false).await?;
                let parent = source.parent_id.clone().unwrap_or_default();
                let siblings = list_objects(db, &place, "lesson", ListOptions::parents(vec![parent.clone()])).await?;
                let made = insert_live(db, &place, at_ms, "lesson", &parent, siblings.len() as i64, format!("{} (copy)", source.name), lesson_data(&source)).await?;
                log_object(&ctx, None, &made);
                let mut all = siblings;
                all.push(made.clone());
                reorder(&ctx, db, &place, all, made, source.position + 1).await?;
            }
            "delete-lesson" => {
                let before = lesson_of_course(db, &place, &course.id, id, true).await?;
                trash(&ctx, db, &place, &before, at_ms).await?;
            }
            _ => {}
        }
    }
    if operations.iter().any(|op| op["op"] == "delete-lesson" || op["op"] == "delete-module") {
        lessons_changed(&ctx, &course.id);
    }
    let outline = outline_of(db, &place, course).await?;
    Ok(if ctx.activity.recorded() { course_out(&outline) } else { kept(&ctx, course_out(&outline)) })
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = course_row(db, &place, input["id"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let status = if input.get("published") == Some(&Value::Bool(false)) { "draft" } else { "published" };
    let mut outline = outline_of(db, &place, before.clone()).await?;
    if before.status == status {
        return Ok(kept(&ctx, course_out(&outline)));
    }
    if status == "published" && outline.lessons.is_empty() {
        return Err(invalid("id", format!("\"{}\" is empty: add a lesson before publishing it. It stays a draft.", before.name)).into());
    }
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { status: Some(status.to_owned()), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    lessons_changed(&ctx, &after.id);
    outline.course = after;
    Ok(course_out(&outline))
}

async fn kind_of(db: &Db, place: &Place, id: &str, kinds: &str) -> Result<String, Error> {
    let row = one(
        db,
        &format!("SELECT kind FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind IN ({kinds}) AND deleted_at IS NULL"),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    row.map(|r| r.string("kind")).ok_or_else(|| not_found().into())
}

async fn course_id_of(db: &Db, place: &Place, part: &ObjectRow) -> Result<String, Error> {
    let parent = part.parent_id.clone().unwrap_or_default();
    if part.kind == "module" {
        return Ok(parent);
    }
    Ok(get_object(db, place, "module", &parent, Find::default()).await?.parent_id.unwrap_or_default())
}

fn kind_static(kind: &str) -> &'static str {
    match kind {
        "course" => "course",
        "module" => "module",
        _ => "lesson",
    }
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let id = input["id"].as_str().unwrap_or("");
    let kind = kind_static(&kind_of(db, &place, id, "'course', 'module', 'lesson'").await?);
    let target = get_object(db, &place, kind, id, Find { lock: true, trash: false }).await?;
    let modules = match kind {
        "course" => list_objects(db, &place, "module", ListOptions::parents(vec![target.id.clone()])).await?,
        "module" => vec![target.clone()],
        _ => Vec::new(),
    };
    if !modules.is_empty() {
        for l in list_objects(db, &place, "lesson", ListOptions::parents(modules.iter().map(|m| m.id.clone()).collect())).await? {
            trash(&ctx, db, &place, &l, at_ms).await?;
        }
    }
    if kind == "course" {
        for m in &modules {
            trash(&ctx, db, &place, m, at_ms).await?;
        }
    }
    trash(&ctx, db, &place, &target, at_ms).await?;
    if kind != "course" {
        lessons_changed(&ctx, &course_id_of(db, &place, &target).await?);
    }
    Ok(json!({ "id": target.id, "kind": kind, "deletedAt": iso(at_ms) }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let course = course_row(db, &place, input["id"].as_str().unwrap_or(""), Find::default()).await?;
    Ok(course_out(&outline_of(db, &place, course).await?))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let options = match input.get("status").and_then(Value::as_str) {
        Some(status) => ListOptions::status(status),
        None => ListOptions::default(),
    };
    let mut courses = Vec::new();
    for c in list_objects(db, &place, "course", options).await? {
        courses.push(course_out(&outline_of(db, &place, c).await?));
    }
    Ok(json!({ "courses": courses }))
}

async fn schedule(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input["id"].as_str().unwrap_or("");
    let kind = kind_static(&kind_of(db, &place, id, "'module', 'lesson'").await?);
    let before = get_object(db, &place, kind, id, Find { lock: true, trash: false }).await?;
    let course = course_row(db, &place, &course_id_of(db, &place, &before).await?, Find::default()).await?;
    let rule = &input["release"];
    if let Some(problem) = check_waits_on_earlier(&outline_of(db, &place, course).await?, &before.id, rule) {
        return Err(invalid("release", problem).into());
    }
    let current = if kind == "module" { module_data(&before)["release"].clone() } else { lesson_data(&before)["release"].clone() };
    if same_value(&current, rule) {
        return Ok(kept(&ctx, json!({ "id": before.id, "kind": kind, "release": current })));
    }
    let data = spread(&before.data, &json!({ "release": rule }));
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { data: Some(data), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    Ok(json!({ "id": after.id, "kind": kind, "release": rule }))
}

async fn unlock(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    require_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?;
    live_member(db, &place, &contact_id, false).await?;
    let id = input["id"].as_str().unwrap_or("");
    let kind = kind_of(db, &place, id, "'module', 'lesson'").await?;
    let lessons = if kind == "lesson" {
        vec![get_object(db, &place, "lesson", id, Find::default()).await?]
    } else {
        list_objects(db, &place, "lesson", ListOptions::parents(vec![id.to_owned()])).await?
    };
    let module_id = if kind == "module" { id.to_owned() } else { lessons.first().and_then(|l| l.parent_id.clone()).unwrap_or_default() };
    let course_id = get_object(db, &place, "module", &module_id, Find::default()).await?.parent_id.unwrap_or_default();
    let mut opened = Vec::new();
    for lesson in &lessons {
        let before = lock_progress(db, &place, &contact_id, &lesson.id).await?;
        if before.as_ref().is_some_and(|b| b.unlocked_early_at.is_some()) {
            continue;
        }
        let after = put_progress(
            db,
            &place,
            &contact_id,
            &lesson.id,
            &course_id,
            ctx.now(),
            ProgressWrite {
                started_at: before.as_ref().and_then(|b| b.started_at),
                completed_at: before.as_ref().and_then(|b| b.completed_at),
                position_seconds: before.as_ref().map_or(0, |b| b.position_seconds),
                unlocked_early_at: Some(ctx.now()),
            },
        )
        .await?;
        log_progress(&ctx, before.as_ref(), &after);
        opened.push(lesson.id.clone());
    }
    if opened.is_empty() {
        return Ok(kept(&ctx, json!({ "contactId": contact_id, "lessonIds": [] })));
    }
    Ok(json!({ "contactId": contact_id, "lessonIds": opened }))
}

async fn members(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let course = course_row(db, &place, input["id"].as_str().unwrap_or(""), Find::default()).await?;
    let found = rows(
        db,
        "SELECT DISTINCT m.contact_id FROM membership_members m
           JOIN membership_entitlements e ON e.sub_account_id = m.sub_account_id AND e.account_id = m.account_id AND e.contact_id = m.contact_id AND e.ended_at IS NULL
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.status IN ('invited', 'active')",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    let ids: Vec<String> = found.iter().map(|r| r.string("contact_id")).collect();
    let opened = opened_for_each(db, &place, &ids, ctx.now()).await?;
    let holders: Vec<String> = ids.into_iter().filter(|id| opened.get(id).is_some_and(|o| opens(o, "course", &course.id))).collect();
    let seen: Vec<String> = visible_contacts(&ctx, db, &place, &holders).await?.into_iter().collect();
    let names = names_shown(&ctx, &place, &seen).await?;
    let mut members: Vec<Value> = seen.iter().map(|id| json!({ "contactId": id, "name": names.get(id) })).collect();
    members.sort_by_key(|m| m["name"].as_str().unwrap_or("").to_lowercase());
    Ok(json!({ "members": members }))
}

pub fn tools() -> Vec<Tool> {
    let create_tool = record_tool(Tool {
        name: "memberships.courses.create",
        title: "Create a course",
        description: "Creates a course as a private draft, with its modules and lessons in one go (a lesson holds video, audio, text, files, a builder page, a quiz or an assignment). It stays a draft until published: no Member or visitor can open it. Members see it once it is published and in a published Offer they hold.",
        input: z::object([
            ("name", z::string().max(200)),
            ("description", z::string().max(10_000).optional()),
            ("coverUrl", cover_input()),
            ("comments", z::boolean().optional()),
            ("autoAdvance", z::boolean().optional()),
            ("modules", z::array(module_input()).max(100).optional()),
        ]),
        output: course_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        copy: config_copy(),
        examples: vec![json!({ "name": "Yoga basics", "modules": [{ "name": "Start here", "lessons": [{ "name": "Welcome", "kind": "text", "body": "Hello" }] }] }), json!({ "name": "Pilates" })],
        handler: handler(create),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "memberships.courses.update",
        title: "Change a course",
        description: "Changes a course's name, description, cover picture, comments and next-lesson setting, and its outline through operations applied in order: add, rename, move or delete a module; add, change, move (to another module too), duplicate or delete a lesson. A deleted lesson or module goes to the trash and its Members' progress stays. Changes to a published course reach Members at once.",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().max(200).optional()),
            ("description", z::string().max(10_000).optional()),
            ("coverUrl", cover_input()),
            ("comments", z::boolean().optional()),
            ("autoAdvance", z::boolean().optional()),
            ("certificateTemplateId", ID.clone().nullable().optional()),
            ("operations", z::array(op_schema()).max(200).optional()),
        ]),
        output: course_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Yoga for everyone" }), json!({ "id": EXAMPLE_ID, "comments": false })],
        handler: handler(update),
        ..Tool::default()
    });
    let generate_tool = record_tool(Tool {
        name: "memberships.courses.generate",
        title: "Draft a course with AI",
        description: "Drafts a course from a description with AI: a private draft with its modules and lessons, lesson text, quiz questions and a description, to edit before publishing; it is never published by itself. Paid from the Wallet as AI (drafting), held before the model runs and charged what it used; refused when the Wallet cannot cover it, and a failed generation saves nothing. Undo puts the draft in the trash; the charge stays, since the generation ran.",
        input: generate_input(),
        output: course_out_schema(),
        tables: vec!["membership_objects", "ai_calls", "ai_cache"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        spends: Some(Spends { estimate: at_account_price(vec![(madops_base::pricing::NEON_ITEM, 1.0)], generate_estimate()), reserve: None, when_refused: None, named: None }),
        copy: config_copy(),
        includes: vec!["ai.text.draft"],
        examples: vec![json!({ "description": "A beginner yoga course for office workers", "lessons": 6 })],
        handler: handler(generate),
        ..Tool::default()
    });
    let generate_preview_tool = record_tool(Tool {
        name: "memberships.courses.generate.preview",
        title: "Preview drafting a course with AI",
        description: "What memberships.courses.generate would draft for this ask, before anything is generated or charged: the course asked for (its subject, level, number of lessons, language and quizzes) and the most it is likely to cost from the Wallet. The assistant shows it on a card with Create, Edit and Not now.",
        input: generate_input(),
        output: z::object([
            ("outline", z::string()),
            ("lessons", z::number().int()),
            ("level", z::enumeration(&LEVELS)),
            ("language", z::string().nullable()),
            ("quizzes", z::boolean()),
            ("cost", z::object([("amountMicros", z::number().int()), ("currency", z::string()), ("description", z::string())])),
            ("charged", z::literal(json!(false))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({ "description": "A beginner breathing course", "lessons": 5 })],
        handler: handler(generate_preview),
        ..Tool::default()
    });
    let publish_tool = record_tool(Tool {
        name: "memberships.courses.publish",
        title: "Publish a course",
        description: "Publishes a draft course, so Members holding a published Offer that includes it see it at once, or takes it back to draft (published: false). A course with no lessons cannot be published.",
        input: z::object([("id", ID.clone()), ("published", z::boolean().optional())]),
        output: course_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID }), json!({ "id": EXAMPLE_ID, "published": false })],
        handler: handler(publish),
        ..Tool::default()
    });
    let remove_tool = record_tool(Tool {
        name: "memberships.courses.delete",
        title: "Delete a course, module or lesson",
        description: "Sends a course (with its modules and lessons), a module (with its lessons) or a lesson to the trash, by its id. Members' progress stays, so undo brings it back in its place with their completions intact.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("id", ID.clone()), ("kind", z::enumeration(&["course", "module", "lesson"])), ("deletedAt", instant())]),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Delete),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "memberships.courses.get",
        title: "Read a course",
        description: "A course with its modules and lessons, their content and release rules, as staff build it.",
        input: z::object([("id", ID.clone())]),
        output: course_out_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.courses.list",
        title: "List courses",
        description: "The Sub-account's courses, drafts and published, with their outlines.",
        input: z::object([("status", z::enumeration(&["draft", "published"]).optional())]),
        output: z::object([("courses", z::array(course_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let schedule_tool = record_tool(Tool {
        name: "memberships.courses.schedule.update",
        title: "Set when a module or lesson opens",
        description: "Sets when a module or lesson opens for each Member: at once, on a date, a number of days after the Member's current access to the course began, once the previous lesson is complete, or once an earlier lesson is complete, its quiz passed or its assignment approved. A lesson can wait only for an earlier one.",
        input: z::object([("id", ID.clone()), ("release", release())]),
        output: z::object([("id", ID.clone()), ("kind", z::enumeration(&["module", "lesson"])), ("release", release())]),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "release": { "kind": "days", "days": 7 } })],
        handler: handler(schedule),
        ..Tool::default()
    });
    let unlock_tool = record_tool(Tool {
        name: "memberships.lessons.unlock",
        title: "Open a lesson early for one Member",
        description: "Opens a locked lesson, or every lesson of a module, early for one Member, whatever its schedule; other Members' schedules are unchanged. Undo locks it again.",
        input: z::object([("id", ID.clone()), ("contactId", ID.clone())]),
        output: z::object([("contactId", ID.clone()), ("lessonIds", z::array(ID.clone()))]),
        tables: vec!["membership_progress"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "contactId": EXAMPLE_ID })],
        handler: handler(unlock),
        ..Tool::default()
    });
    let members_tool = record_tool(Tool {
        name: "memberships.courses.members",
        title: "List a course's Members",
        description: "The Members who have a course now, through an Offer or on its own, by name. Only Contacts the caller's Role shows them are listed.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("members", z::array(z::object([("contactId", ID.clone()), ("name", z::string().nullable())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(members),
        ..Tool::default()
    });
    vec![create_tool, update_tool, generate_tool, generate_preview_tool, publish_tool, remove_tool, get_tool, list_tool, schedule_tool, unlock_tool, members_tool]
}

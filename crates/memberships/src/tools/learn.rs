// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::record::country::place_language;
use madops_base::record::kinds::standard_values;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, forbidden, hold_records, lock_key, not_found, one, place_of, record_tool, rows, text};
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, UndoRule, handler, WhenPaused};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::assessments::{latest_attempt, latest_attempt_schema, quiz_tries_left};
use super::certificates::issue_certificate;
use super::common::{ID, MEMBER, instant, require_contacts};
use super::files::staff_of;
use super::portal::{business_name, member_part};
use crate::access::{held_member_here, member_here, opened_for, opens};
use crate::courses::{LESSON_KINDS, LessonStates, MemberProgress, Outline, TO_FINISH, course_data, lesson_data, lesson_states, outline_of, plain_question, progress_of};
use crate::files::library_file;
use crate::members::{is_member, live_member, member_name, member_row};
use crate::openings::OPENED;
use crate::pages::{PAGE_LINK, published_page_link};
use crate::points::{AwardOptions, Moment, award, award_by_rule};
use crate::portal::{PORTAL_URL_CALLS, portal_action, portal_url};
use crate::progress::{LessonPlace, ProgressWrite, log_progress, put_progress, record_completion, start_lesson, take_progress};
use crate::store::{Find, ListOptions, ObjectRow, find_object, list_objects, member_data};
use crate::util::{at, event, iso_value};
use crate::store::permission;

pub const COURSE_COMPLETED: &str = "memberships.course.completed";
pub const LESSON_COMPLETED: &str = "memberships.lesson.completed";
pub const MODULE_COMPLETED: &str = "memberships.module.completed";
const CERTIFICATE_FAILED: &str = "memberships.certificate.failed";
const COURSE_COMPLETION: &str = "memberships.course-completion";
pub const LESSONS_CHANGED: &str = "memberships.course.lessons-changed";
pub const LESSONS_ANNOUNCE: &str = "memberships.lessons.announce";
const LESSONS_PURPOSE: &str = "informational:portal-lessons";

fn lesson_progress_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("moduleId", ID.clone()),
        ("name", z::string()),
        ("kind", z::enumeration(&LESSON_KINDS)),
        ("open", z::boolean()),
        ("opensAt", instant().nullable()),
        ("waitingFor", z::string().nullable()),
        ("completedAt", instant().nullable()),
    ])
}

fn course_progress_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("description", z::string()),
        ("coverUrl", z::string().nullable()),
        ("lessons", z::number().int()),
        ("completed", z::number().int()),
        ("completedAt", instant().nullable()),
        ("modules", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("lessons", z::array(lesson_progress_schema()))]))),
    ])
}

pub async fn course_of_lesson(db: &Db, place: &Place, lesson: &ObjectRow) -> Result<Option<ObjectRow>, Error> {
    let Some(module) = find_object(db, place, "module", lesson.parent_id.as_deref().unwrap_or(""), Find::default()).await? else { return Ok(None) };
    find_object(db, place, "course", module.parent_id.as_deref().unwrap_or(""), Find::default()).await
}

pub struct Reached {
    pub course: ObjectRow,
    pub outline: Outline,
    pub progress: MemberProgress,
    pub states: LessonStates,
}

pub struct OpenedLesson {
    pub lesson: ObjectRow,
    pub course: ObjectRow,
    pub outline: Outline,
    pub progress: MemberProgress,
    pub states: LessonStates,
}

pub async fn course_for_member(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, course_id: &str) -> Result<Reached, Error> {
    let at_ms = ctx.now();
    let course = find_object(db, place, "course", course_id, Find::default()).await?;
    let Some(course) = course.filter(|c| c.status == "published") else { return Err(not_found().into()) };
    let opened = opened_for(db, place, contact_id, at_ms).await?;
    if !opens(&opened, "course", &course.id) {
        return Err(not_found().into());
    }
    let outline = outline_of(db, place, course.clone()).await?;
    let progress = progress_of(db, place, contact_id, std::slice::from_ref(&course.id)).await?;
    let states = lesson_states(&outline, &progress, at_ms, opened.since.get(&course.id).copied());
    Ok(Reached { course, outline, progress, states })
}

pub async fn open_lesson(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, lesson_id: &str) -> Result<OpenedLesson, Error> {
    let Some(lesson) = find_object(db, place, "lesson", lesson_id, Find::default()).await? else { return Err(not_found().into()) };
    let Some(course) = course_of_lesson(db, place, &lesson).await? else { return Err(not_found().into()) };
    let reached = course_for_member(ctx, db, place, contact_id, &course.id).await?;
    let state = reached.states.get(&lesson.id);
    if !state.is_some_and(|s| s.open) {
        let waiting = state.and_then(|s| s.waiting_for.clone()).unwrap_or_else(|| "is not open yet".to_owned());
        return Err(forbidden(format!("\"{}\" is locked: it {waiting}.", lesson.name), None).into());
    }
    Ok(OpenedLesson { lesson, course: reached.course, outline: reached.outline, progress: reached.progress, states: reached.states })
}

async fn course_completed_at(db: &Db, place: &Place, contact_id: &str, course_id: &str) -> Result<Option<i64>, Error> {
    let row = one(
        db,
        "SELECT completed_at FROM membership_completions WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND course_id = $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(course_id)],
    )
    .await?;
    Ok(row.and_then(|r| r.ms("completed_at")))
}

fn progress_out(outline: &Outline, states: &LessonStates, progress: &MemberProgress, completed_at: Option<i64>) -> Value {
    let modules: Vec<Value> = outline
        .modules
        .iter()
        .map(|m| {
            let lessons: Vec<Value> = outline
                .lessons
                .iter()
                .filter(|l| l.parent_id.as_deref() == Some(m.id.as_str()))
                .map(|l| {
                    let s = states.get(&l.id);
                    json!({
                        "id": l.id,
                        "moduleId": m.id,
                        "name": l.name,
                        "kind": lesson_data(l)["kind"],
                        "open": s.is_some_and(|s| s.open),
                        "opensAt": iso_value(s.and_then(|s| s.opens_at)),
                        "waitingFor": s.and_then(|s| s.waiting_for.clone()),
                        "completedAt": iso_value(progress.completed.get(&l.id).copied()),
                    })
                })
                .collect();
            json!({ "id": m.id, "name": m.name, "lessons": lessons })
        })
        .collect();
    json!({
        "id": outline.course.id,
        "name": outline.course.name,
        "description": course_data(&outline.course)["description"],
        "coverUrl": course_data(&outline.course)["coverUrl"],
        "lessons": outline.lessons.len(),
        "completed": outline.lessons.iter().filter(|l| progress.completed.contains_key(&l.id)).count(),
        "completedAt": iso_value(completed_at),
        "modules": modules,
    })
}

pub fn lesson_place(lesson: &ObjectRow, outline: &Outline) -> LessonPlace {
    LessonPlace { lesson_id: lesson.id.clone(), module_id: lesson.parent_id.clone().unwrap_or_default(), course_id: outline.course.id.clone() }
}

async fn certify(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, course: &ObjectRow) -> Result<(), Error> {
    let data = course_data(course);
    let Some(template_id) = data["certificateTemplateId"].as_str() else { return Ok(()) };
    let Some(template) = find_object(db, place, "certificate-template", template_id, Find::default()).await? else { return Ok(()) };
    let had = one(
        db,
        "SELECT 1 AS found FROM membership_certificates WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND course_id = $4 AND source = 'course' LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(&course.id)],
    )
    .await?;
    if had.is_some() {
        return Ok(());
    }
    match issue_certificate(ctx, db, place, &template, contact_id, "course", Some(&course.id)).await {
        Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
            let who = member_name(db, place, contact_id).await?.unwrap_or_else(|| "a Member".to_owned());
            let staff = staff_of(db, place, contact_id).await?;
            event(
                ctx,
                CERTIFICATE_FAILED,
                Some(("contact", contact_id)),
                json!({
                    "contactId": contact_id,
                    "courseId": course.id,
                    "templateId": template.id,
                    "notify": { "userIds": staff.theirs, "others": staff.others, "title": format!("{}: no certificate for {who}", course.name), "body": error.message, "recordId": contact_id },
                }),
            );
            Ok(())
        }
        issued => issued.map(|_| ()),
    }
}

pub struct Completed {
    pub changed: bool,
    pub course_completed: bool,
}

pub async fn complete_lesson(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, lesson: &ObjectRow, outline: &Outline) -> Result<Completed, Error> {
    let at_ms = ctx.now();
    let course_id = outline.course.id.clone();
    let taken = take_progress(ctx, db, place, contact_id, &lesson_place(lesson, outline)).await?;
    let before = taken.before.clone();
    if before.as_ref().is_some_and(|b| b.completed_at.is_some()) {
        return Ok(Completed { changed: false, course_completed: false });
    }
    let after = put_progress(
        db,
        place,
        contact_id,
        &lesson.id,
        &course_id,
        at_ms,
        ProgressWrite {
            started_at: taken.started_at,
            completed_at: Some(at_ms),
            position_seconds: before.as_ref().map_or(0, |b| b.position_seconds),
            unlocked_early_at: before.as_ref().and_then(|b| b.unlocked_early_at),
        },
    )
    .await?;
    log_progress(ctx, before.as_ref(), &after);
    taken.raise_started(ctx);
    let on = Some(("contact", contact_id));
    event(ctx, LESSON_COMPLETED, on, json!({ "contactId": contact_id, "courseId": course_id, "lessonId": lesson.id }));
    award(ctx, db, place, contact_id, "lesson-completed", &lesson.id, AwardOptions::default()).await?;
    lock_key(db, &[COURSE_COMPLETION, &place.sub_account_id, contact_id, &course_id]).await?;
    let progress = progress_of(db, place, contact_id, std::slice::from_ref(&course_id)).await?;
    let module_id = lesson.parent_id.clone();
    let in_module: Vec<&ObjectRow> = outline.lessons.iter().filter(|l| l.parent_id == module_id).collect();
    if let Some(module_id) = &module_id {
        if !in_module.is_empty() && in_module.iter().all(|l| progress.completed.contains_key(&l.id)) {
            event(ctx, MODULE_COMPLETED, on, json!({ "contactId": contact_id, "courseId": course_id, "moduleId": module_id }));
        }
    }
    let course_completed = complete_course(ctx, db, place, contact_id, outline, &progress, at_ms).await?;
    Ok(Completed { changed: true, course_completed })
}

async fn complete_course(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, outline: &Outline, progress: &MemberProgress, at_ms: i64) -> Result<bool, Error> {
    let course_id = &outline.course.id;
    if outline.lessons.is_empty() || !outline.lessons.iter().all(|l| progress.completed.contains_key(&l.id)) {
        return Ok(false);
    }
    let made = record_completion(db, place, contact_id, course_id, at(at_ms)).await?;
    if made {
        event(ctx, COURSE_COMPLETED, Some(("contact", contact_id)), json!({ "contactId": contact_id, "courseId": course_id }));
        award_by_rule(ctx, db, place, contact_id, Moment::CourseCompleted(course_id.clone())).await?;
    }
    certify(ctx, db, place, contact_id, &outline.course).await?;
    Ok(made)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "courses").await?;
    let contact_id = held_member_here(&ctx, db, &place, &[]).await?;
    let OpenedLesson { lesson, outline, progress, .. } = open_lesson(&ctx, db, &place, &contact_id, input["lessonId"].as_str().unwrap_or("")).await?;
    let complete = input.get("videoEnded") == Some(&Value::Bool(true)) || input.get("completed") == Some(&Value::Bool(true));
    let mut changed = false;
    let mut course_completed = false;
    if complete {
        let left = progress.to_finish(&lesson);
        if !left.is_empty() && !progress.completed.contains_key(&lesson.id) {
            let needs: Vec<&str> = left.iter().map(|part| if *part == "quiz" { "you pass its quiz" } else { "its assignment is approved" }).collect();
            return Err(forbidden(format!("You can finish this lesson once {}.", needs.join(" and ")), None).into());
        }
        let done = complete_lesson(&ctx, db, &place, &contact_id, &lesson, &outline).await?;
        changed = done.changed;
        course_completed = done.course_completed;
    } else {
        let taken = take_progress(&ctx, db, &place, &contact_id, &lesson_place(&lesson, &outline)).await?;
        let before = taken.before.clone();
        let position = input.get("positionSeconds").and_then(Value::as_i64).unwrap_or_else(|| before.as_ref().map_or(0, |b| b.position_seconds));
        let completed_at = if input.get("completed") == Some(&Value::Bool(false)) { None } else { before.as_ref().and_then(|b| b.completed_at) };
        let same = before.as_ref().is_some_and(|b| b.position_seconds == position && b.completed_at.is_none() == completed_at.is_none());
        if taken.starts || (!same && (before.is_some() || position != 0 || completed_at.is_some())) {
            let after = put_progress(
                db,
                &place,
                &contact_id,
                &lesson.id,
                &outline.course.id,
                ctx.now(),
                ProgressWrite { started_at: taken.started_at, completed_at, position_seconds: position, unlocked_early_at: before.as_ref().and_then(|b| b.unlocked_early_at) },
            )
            .await?;
            log_progress(&ctx, before.as_ref(), &after);
            taken.raise_started(&ctx);
            changed = true;
        }
    }
    let progress = progress_of(db, &place, &contact_id, std::slice::from_ref(&outline.course.id)).await?;
    let opened = opened_for(db, &place, &contact_id, ctx.now()).await?;
    let states = lesson_states(&outline, &progress, ctx.now(), opened.since.get(&outline.course.id).copied());
    let after_index = outline.lessons.iter().position(|l| l.id == lesson.id).map_or(0, |i| i + 1);
    let auto = course_data(&outline.course)["autoAdvance"].as_bool().unwrap_or(false);
    let next = if auto { outline.lessons[after_index..].iter().find(|l| states.get(&l.id).is_some_and(|s| s.open)) } else { None };
    let out = json!({
        "lessonId": lesson.id,
        "completed": progress.completed.contains_key(&lesson.id),
        "courseCompleted": course_completed,
        "progress": { "completed": outline.lessons.iter().filter(|l| progress.completed.contains_key(&l.id)).count(), "lessons": outline.lessons.len() },
        "nextLessonId": next.map(|l| l.id.clone()),
    });
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let member = ctx.tenant.principal.kind == PrincipalKind::Member;
    let asked = input.get("contactId").and_then(Value::as_str).map(str::to_owned);
    let contact_id = if member {
        member_part(db, &place, "courses").await?;
        let me = member_here(&ctx, db, &place).await?;
        if asked.as_ref().is_some_and(|a| *a != me) {
            return Err(not_found().into());
        }
        me
    } else {
        let Some(asked) = asked else { return Err(not_found().into()) };
        require_contacts(&ctx, db, &place, std::slice::from_ref(&asked)).await?;
        live_member(db, &place, &asked, false).await?;
        asked
    };
    let opened = opened_for(db, &place, &contact_id, at_ms).await?;
    let course_id = input.get("courseId").and_then(Value::as_str);
    let courses: Vec<ObjectRow> = match course_id {
        Some(id) => {
            let course = find_object(db, &place, "course", id, Find::default()).await?;
            match course {
                Some(c) if !(member && (c.status != "published" || !opens(&opened, "course", &c.id))) => vec![c],
                _ => return Err(not_found().into()),
            }
        }
        None => {
            let all = list_objects(db, &place, "course", ListOptions::default()).await?;
            let ids: Vec<String> = all.iter().map(|c| c.id.clone()).collect();
            let with_progress = progress_of(db, &place, &contact_id, &ids).await?.completed.len();
            all.into_iter().filter(|c| if member { c.status == "published" && opens(&opened, "course", &c.id) } else { opens(&opened, "course", &c.id) || with_progress > 0 }).collect()
        }
    };
    let mut out = Vec::new();
    for course in courses {
        let course_key = course.id.clone();
        let outline = outline_of(db, &place, course).await?;
        let progress = progress_of(db, &place, &contact_id, std::slice::from_ref(&course_key)).await?;
        if !member && course_id.is_none() && !opens(&opened, "course", &course_key) && !outline.lessons.iter().any(|l| progress.completed.contains_key(&l.id)) {
            continue;
        }
        let states = lesson_states(&outline, &progress, at_ms, opened.since.get(&course_key).copied());
        let completed_at = course_completed_at(db, &place, &contact_id, &course_key).await?;
        out.push(progress_out(&outline, &states, &progress, completed_at));
    }
    Ok(json!({ "contactId": contact_id, "courses": out }))
}

async fn lesson(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "courses").await?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let OpenedLesson { lesson: row, course, progress, .. } = open_lesson(&ctx, db, &place, &contact_id, input["id"].as_str().unwrap_or("")).await?;
    let d = lesson_data(&row);
    let page_row = match d["pageId"].as_str() {
        None => None,
        Some(id) => find_object(db, &place, "page", id, Find::default()).await?,
    };
    let page = match page_row.filter(|p| p.status == "published") {
        Some(p) => published_page_link(&ctx, &p).await?,
        None => None,
    };
    let mut files = Vec::new();
    for file_id in d["fileIds"].as_array().cloned().unwrap_or_default() {
        let Some(f) = library_file(&ctx, file_id.as_str().unwrap_or("")).await? else { continue };
        files.push(json!({ "id": f["id"], "name": f["name"], "contentType": f["contentType"], "url": f["link"]["url"], "expiresAt": f["link"]["expiresAt"] }));
    }
    let quiz = if d["quiz"].is_null() {
        Value::Null
    } else {
        let questions: Vec<Value> = d["quiz"]["questions"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(plain_question)
            .map(|q| json!({ "id": q.id, "text": q.text, "choices": q.choices, "multiple": q.multiple }))
            .collect();
        json!({ "questions": questions, "passPercent": d["quiz"]["passPercent"], "retakes": d["quiz"]["retakes"], "attemptsLeft": quiz_tries_left(db, &place, &contact_id, &row.id, &d["quiz"]).await? })
    };
    let kind = d["kind"].as_str().unwrap_or("");
    let attempt = if kind == "quiz" || kind == "assignment" || !d["quiz"].is_null() || !d["assignment"].is_null() { latest_attempt(db, &place, &contact_id, &row.id).await? } else { Value::Null };
    Ok(json!({
        "id": row.id,
        "courseId": course.id,
        "name": row.name,
        "kind": d["kind"],
        "body": d["body"],
        "videoId": d["videoId"],
        "fileIds": d["fileIds"],
        "pageId": d["pageId"],
        "quiz": quiz,
        "assignment": d["assignment"],
        "completedAt": iso_value(progress.completed.get(&row.id).copied()),
        "comments": course_data(&course)["comments"],
        "attempt": attempt,
        "toFinish": progress.to_finish(&row),
        "page": page,
        "files": files,
    }))
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "courses").await?;
    let contact_id = held_member_here(&ctx, db, &place, &[]).await?;
    let OpenedLesson { lesson, outline, .. } = open_lesson(&ctx, db, &place, &contact_id, input["lessonId"].as_str().unwrap_or("")).await?;
    let started = start_lesson(&ctx, db, &place, &contact_id, &lesson_place(&lesson, &outline)).await?;
    let out = json!({ "lessonId": lesson.id, "courseId": outline.course.id, "startedAt": iso_value(started.row.as_ref().and_then(|r| r.started_at)) });
    Ok(if started.started { out } else { kept(&ctx, out) })
}

async fn finish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let course_id = input.get("recordId").and_then(Value::as_str).unwrap_or("");
    let left = rows(
        db,
        "SELECT DISTINCT p.contact_id FROM membership_progress p
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.course_id = $3::uuid AND p.completed_at IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM membership_completions c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.contact_id = p.contact_id AND c.course_id = p.course_id)
            AND NOT EXISTS (SELECT 1 FROM membership_objects m
                              JOIN membership_objects l ON l.sub_account_id = $1 AND l.account_id = $2 AND l.parent_id = m.id AND l.kind = 'lesson' AND l.deleted_at IS NULL
                             WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.parent_id = p.course_id AND m.kind = 'module' AND m.deleted_at IS NULL
                               AND NOT EXISTS (SELECT 1 FROM membership_progress d WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.contact_id = p.contact_id AND d.lesson_id = l.id AND d.completed_at IS NOT NULL))
          ORDER BY p.contact_id",
        &[text(&place.sub_account_id), text(&place.account_id), text(course_id)],
    )
    .await?;
    let ids: Vec<String> = left.iter().map(|r| r.string("contact_id")).collect();
    hold_records(db, &place, &ids).await?;
    let mut completed = 0;
    for contact_id in &ids {
        if !is_member(member_row(db, &place, contact_id, false).await?.as_ref()) {
            continue;
        }
        lock_key(db, &[COURSE_COMPLETION, &place.sub_account_id, contact_id, course_id]).await?;
        let Ok(reached) = course_for_member(&ctx, db, &place, contact_id, course_id).await else { continue };
        completed += i64::from(complete_course(&ctx, db, &place, contact_id, &reached.outline, &reached.progress, ctx.now()).await?);
    }
    let out = json!({ "completed": completed });
    Ok(if completed == 0 { kept(&ctx, out) } else { out })
}

async fn announce(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "lessons": 0, "skipped": skipped })));
    let Some(contact_id) = input.get("recordId").and_then(Value::as_str).filter(|_| input["recordKind"] == "contact") else { return nothing("The event names no Member.") };
    hold_records(db, &place, &[contact_id.to_owned()]).await?;
    let now = ctx.now();
    let told = one(
        db,
        "UPDATE membership_members m SET lessons_told_at = $4
           FROM (SELECT contact_id, lessons_told_at FROM membership_members WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND status IN ('invited', 'active') FOR UPDATE) was
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.contact_id = was.contact_id RETURNING was.lessons_told_at",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), at(now)],
    )
    .await?;
    let Some(told) = told.and_then(|r| r.ms("lessons_told_at")) else { return nothing("They are no longer a Member.") };
    let Ok(portal) = member_part(db, &place, "courses").await else { return nothing("The portal shows no courses.") };
    let held = opened_for(db, &place, contact_id, now).await?;
    let mut news: Vec<(Outline, Vec<String>)> = Vec::new();
    for course_id in held.items.get("course").into_iter().flatten() {
        let Ok(reached) = course_for_member(&ctx, db, &place, contact_id, course_id).await else { continue };
        let since = held.since.get(course_id).copied();
        let before = lesson_states(&reached.outline, &reached.progress, since.map_or(told, |since| told.max(since)), since);
        let open = |states: &LessonStates, id: &str| states.get(id).is_some_and(|s| s.open);
        let opened: Vec<String> = reached.outline.lessons.iter().filter(|l| open(&reached.states, &l.id) && !open(&before, &l.id) && !reached.progress.completed.contains_key(&l.id)).map(|l| l.name.clone()).collect();
        if !opened.is_empty() {
            news.push((reached.outline, opened));
        }
    }
    if news.is_empty() {
        return nothing("No lesson opened since.");
    }
    let reach = standard_values(db, &place, "contact", &[contact_id.to_owned()], &["email".to_owned()], false).await?;
    if reach.get(contact_id).and_then(|r| r.get("email")).and_then(Value::as_str).unwrap_or("").is_empty() {
        return nothing("They have no email.");
    }
    let name = business_name(&ctx, &portal).await?;
    let url = portal_url(&ctx, &portal).await?.unwrap_or_default();
    let base = url.strip_suffix('/').unwrap_or(&url);
    let language = place_language(db, &place).await?;
    let start = words::labelled(language, &words::words(language, "server.portal.lessonsAction", &[]), base);
    let mut lessons = 0;
    let mut skipped = None;
    for (outline, opened) in &news {
        let course = &outline.course;
        let list = opened.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n");
        let body = format!("{}\n\n{list}\n\n{start}", words::words(language, "server.portal.lessons", &[("course", &course.name), ("business", &name)]));
        let subject = match opened.as_slice() {
            [lesson] => words::words(language, "server.portal.lessonSubject", &[("lesson", lesson)]),
            _ => words::counted(language, "server.portal.lessonsSubject", opened.len() as u64, &[("course", &course.name)]),
        };
        let sent = ctx
            .tools()
            .call_with(
                "conversations.send",
                json!({ "contactId": contact_id, "channel": "email", "subject": subject, "body": body, "purpose": LESSONS_PURPOSE, "system": portal_action(language, base, "server.portal.lessonsAction") }),
                NestedCallOptions { key: Some(format!("lessons-opened-{contact_id}-{}-{told}", course.id)), ..NestedCallOptions::default() },
            )
            .await?;
        match sent.into_result() {
            Ok(_) => lessons += opened.len(),
            Err(error) => skipped = Some(error.message),
        }
    }
    if lessons == 0 {
        return nothing(skipped.as_deref().unwrap_or(""));
    }
    Ok(json!({ "lessons": lessons, "skipped": skipped }))
}

pub fn tools() -> Vec<Tool> {
    let update_tool = record_tool(Tool {
        name: "memberships.progress.update",
        title: "Mark a lesson complete",
        description: "A Member marks a lesson complete (or not), saves where they stopped in its video, or has it completed when the video ends. Only a lesson their entitlements and the course's schedule open; one with a quiz not passed or an assignment not approved is refused, saying which; a lesson never started is started by it (as memberships.lessons.start does), and a course's last lesson completes the course, which raises its one event. Answers the next open lesson when the course moves on by itself.",
        input: z::object([("lessonId", ID.clone()), ("completed", z::boolean().optional()), ("positionSeconds", z::number().int().min(0).max(1_000_000).optional()), ("videoEnded", z::boolean().optional())]),
        output: z::object([
            ("lessonId", ID.clone()),
            ("completed", z::boolean()),
            ("courseCompleted", z::boolean()),
            ("progress", z::object([("completed", z::number().int()), ("lessons", z::number().int())])),
            ("nextLessonId", ID.clone().nullable()),
        ]),
        tables: vec!["membership_progress", "membership_completions", "membership_certificates"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        principals: MEMBER.to_vec(),
        includes: vec!["contacts.get"],
        copy: member_data(),
        examples: vec![json!({ "lessonId": EXAMPLE_ID, "completed": true }), json!({ "lessonId": EXAMPLE_ID, "videoEnded": true })],
        handler: handler(update),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "memberships.progress.get",
        title: "Read course progress",
        description: "Course progress: a Member's own for a course they hold (each lesson open or locked, with when it opens, and completed or not), or, for staff, one Member's progress on every course they hold or one course (contactId), as it shows on their Contact.",
        input: z::object([("courseId", ID.clone().optional()), ("contactId", ID.clone().optional())]),
        output: z::object([("contactId", ID.clone()), ("courses", z::array(course_progress_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat(),
        copy: member_data(),
        examples: vec![json!({ "courseId": EXAMPLE_ID }), json!({ "contactId": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let lesson_tool = record_tool(Tool {
        name: "memberships.lessons.get",
        title: "Open a lesson",
        description: "A lesson as a Member opens it: its text, files and page (each with a short-lived link), video and quiz questions (never the answers), with how many attempts at the quiz they have left and their own latest attempt and its review, what must still be done before it can be completed (toFinish: its quiz passed, its assignment approved), only while their entitlement and the course's schedule open it. A locked lesson is refused, saying when it opens; its content and media links are never given out.",
        input: z::object([("id", ID.clone())]),
        output: z::object([
            ("id", ID.clone()),
            ("courseId", ID.clone()),
            ("name", z::string()),
            ("kind", z::enumeration(&LESSON_KINDS)),
            ("body", z::string()),
            ("videoId", ID.clone().nullable()),
            ("fileIds", z::array(ID.clone())),
            ("pageId", ID.clone().nullable()),
            (
                "quiz",
                z::object([
                    ("questions", z::array(z::object([("id", z::string()), ("text", z::string()), ("choices", z::array(z::string())), ("multiple", z::boolean())]))),
                    ("passPercent", z::number().int()),
                    ("retakes", z::number().int()),
                    ("attemptsLeft", z::number().int()),
                ])
                .nullable(),
            ),
            ("assignment", z::object([("instructions", z::string())]).nullable()),
            ("completedAt", instant().nullable()),
            ("comments", z::boolean()),
            ("attempt", latest_attempt_schema().nullable()),
            ("toFinish", z::array(z::enumeration(&TO_FINISH))),
            ("page", z::object([("url", z::string()), ("expiresAt", instant())]).nullable()),
            ("files", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("contentType", z::string()), ("url", z::string()), ("expiresAt", instant())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec![PAGE_LINK, "media.files.get"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(lesson),
        ..Tool::default()
    });
    let start_tool = record_tool(Tool {
        name: "memberships.lessons.start",
        title: "Start a lesson",
        description: "A Member starts a lesson as they open it (the portal calls it when the lesson's page opens): its first start is kept on their progress and raises memberships.lesson.started, with memberships.module.started and memberships.course.started when it is the first lesson they start in its module or course, each once. Only a lesson their entitlements and the course's schedule open. A lesson started already (or completed) is kept as it is; a start is never taken back.",
        input: z::object([("lessonId", ID.clone())]),
        output: z::object([("lessonId", ID.clone()), ("courseId", ID.clone()), ("startedAt", instant().nullable())]),
        tables: vec!["membership_progress"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A lesson started stays started, as a completed course stays completed."),
        permission: permission(RoleAction::Edit),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "lessonId": EXAMPLE_ID })],
        handler: handler(start),
        ..Tool::default()
    });
    let finish_tool = record_tool(Tool {
        name: "memberships.courses.finish",
        title: "Complete a course for Members with nothing left in it",
        description: "The platform's own job, once a lesson is taken out of a course or the course is published: each Member who holds it and has finished every lesson left in it completes it, with its one event, badge and certificate.",
        input: event_job_input(),
        output: z::object([("completed", z::number().int())]),
        tables: vec!["membership_completions", "membership_certificates"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A completed course stays completed."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        on_events: vec![LESSONS_CHANGED],
        when_paused: Some(WhenPaused::Hold),
        includes: vec!["contacts.get"],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": LESSONS_CHANGED, "recordKind": "membership-course", "recordId": EXAMPLE_ID })],
        handler: handler(finish),
        ..Tool::default()
    });
    let announce_tool = record_tool(Tool {
        name: LESSONS_ANNOUNCE,
        title: "Tell a Member lessons opened",
        description: "The platform's own job, when lessons a Member holds have opened on a date or some days after their access began: emails them once which are open now, one email for each course, with a link to their portal, in its own informational category (portal lessons) they can turn off. What opened before their access began, or was told already, is left out.",
        input: event_job_input(),
        output: z::object([("lessons", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["messages", "membership_members"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": OPENED, "recordKind": "contact", "recordId": EXAMPLE_ID })],
        handler: handler(announce),
        ..Tool::default()
    });
    vec![update_tool, get_tool, lesson_tool, start_tool, finish_tool, announce_tool]
}

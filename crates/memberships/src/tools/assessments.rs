// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::event_jobs::event_job_input;
use madops_base::json::same_value;
use madops_base::kit::uuidv7;
use madops_base::record::state::Restored;
use madops_base::record::util::acting_user;
use madops_base::record::{EXAMPLE_ID, Place, RecordUndoTarget, db_of, forbidden, invalid, json_object, not_found, one, place_of, record_tool, rows, text};
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, UndoRule, WhenPaused, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{ID, MEMBER, held_contacts, instant, require_contacts, visible_contacts};
use super::learn::{OpenedLesson, complete_lesson, course_of_lesson, open_lesson};
use super::portal::{MemberEmail, member_part, tell_member};
use crate::access::held_member_here;
use crate::courses::{Outline, answered_right, assignment, lesson_data, outline_of, plain_question, progress_of, quiz, quiz_answers, quiz_input, quiz_key};
use crate::points::{AwardOptions, award};
use crate::progress::take_back_completion;
use crate::portal::PORTAL_URL_CALLS;
use crate::store::{Find, ObjectPatch, ObjectRow, config_copy, find_object, get_object, log_object, member_data, update_object};
use crate::util::{at, big, event, iso, ms_of, unique};
use crate::store::permission;

pub const QUIZ_PASSED: &str = "memberships.quiz.passed";
pub const ASSIGNMENT_APPROVED: &str = "memberships.assignment.approved";
pub const ASSIGNMENT_REVIEWED: &str = "memberships.assignment.reviewed";
pub const ATTEMPT_LINE: &str = "membership-attempt";
const HOMEWORK_PURPOSE: &str = "informational:portal-homework";

const STATUSES: [&str; 4] = ["marked", "submitted", "approved", "rejected"];

#[derive(Clone, Debug, PartialEq)]
struct AttemptRow {
    id: String,
    contact_id: String,
    course_id: String,
    lesson_id: String,
    kind: String,
    attempt: i64,
    answers: Value,
    score_percent: Value,
    passed: Value,
    status: String,
    review: Value,
    version: i64,
    created_at: i64,
}

impl AttemptRow {
    fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            contact_id: row.string("contact_id"),
            course_id: row.string("course_id"),
            lesson_id: row.string("lesson_id"),
            kind: row.string("kind"),
            attempt: row.i64("attempt").unwrap_or(0),
            answers: row.value("answers"),
            score_percent: row.value("score_percent"),
            passed: row.value("passed"),
            status: row.string("status"),
            review: row.value("review"),
            version: big(row, "version"),
            created_at: ms_of(row, "created_at"),
        }
    }

    fn review_part(&self, key: &str) -> Value {
        match self.review.get(key) {
            None | Some(Value::Null) => Value::Null,
            Some(v) => v.clone(),
        }
    }
}

const COLUMNS: &str = "id, contact_id, course_id, lesson_id, kind, attempt, answers, score_percent, passed, status, review, version, created_at";

fn attempt_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("contactId", ID.clone()),
        ("lessonId", ID.clone()),
        ("kind", z::enumeration(&["quiz", "assignment"])),
        ("attempt", z::number().int()),
        ("scorePercent", z::number().int().nullable()),
        ("passed", z::boolean().nullable()),
        ("status", z::enumeration(&STATUSES)),
        ("comment", z::string().nullable()),
        ("retakesLeft", z::number().int().nullable()),
        ("createdAt", instant()),
    ])
}

fn attempt_out(a: &AttemptRow, retakes_left: Option<i64>) -> Value {
    json!({
        "id": a.id,
        "contactId": a.contact_id,
        "lessonId": a.lesson_id,
        "kind": a.kind,
        "attempt": a.attempt,
        "scorePercent": a.score_percent,
        "passed": a.passed,
        "status": a.status,
        "comment": a.review_part("comment"),
        "retakesLeft": retakes_left,
        "createdAt": iso(a.created_at),
    })
}

async fn attempts_of(db: &Db, place: &Place, contact_id: &str, lesson_id: &str, kind: &str) -> Result<Vec<AttemptRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM membership_attempts WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND lesson_id = $4 AND kind = $5 ORDER BY attempt");
    Ok(rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(lesson_id), text(kind)]).await?.iter().map(AttemptRow::from_row).collect())
}

struct Tries {
    latest: i64,
    left: i64,
}

async fn quiz_tries(db: &Db, place: &Place, lesson_ids: &[String], contact_ids: &[String]) -> Result<BTreeMap<(String, String), Tries>, Error> {
    let found = rows(
        db,
        "SELECT a.lesson_id, a.contact_id, max(a.attempt) AS latest,
                CASE WHEN bool_or(a.passed) THEN 0 ELSE greatest(0, coalesce((o.data -> 'quiz' ->> 'retakes')::numeric, 0) + 1 + count(*) FILTER (WHERE a.review -> 'anotherTry' = 'true') - count(*)) END::int AS tries_left
           FROM membership_attempts a
           JOIN membership_objects o ON o.sub_account_id = a.sub_account_id AND o.account_id = a.account_id AND o.id = a.lesson_id
          WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.kind = 'quiz' AND a.lesson_id = ANY ($3::uuid[]) AND a.contact_id = ANY ($4::uuid[])
          GROUP BY a.lesson_id, a.contact_id, o.data",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(lesson_ids), Param::array(contact_ids)],
    )
    .await?;
    Ok(found.iter().map(|r| ((r.string("lesson_id"), r.string("contact_id")), Tries { latest: r.i64("latest").unwrap_or(0), left: r.i64("tries_left").unwrap_or(0) })).collect())
}

pub async fn quiz_tries_left(db: &Db, place: &Place, contact_id: &str, lesson_id: &str, quiz: &Value) -> Result<i64, Error> {
    let tries = quiz_tries(db, place, &[lesson_id.to_owned()], &[contact_id.to_owned()]).await?;
    Ok(tries.values().next().map_or_else(|| quiz["retakes"].as_i64().unwrap_or(0) + 1, |t| t.left))
}

async fn finish_lesson(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, lesson: &ObjectRow, outline: &Outline, finished_since: Option<i64>) -> Result<(), Error> {
    if progress_of(db, place, contact_id, std::slice::from_ref(&outline.course.id)).await?.to_finish(lesson).is_empty() {
        complete_lesson(ctx, db, place, contact_id, lesson, outline).await?;
    } else if let Some(since) = finished_since {
        take_back_completion(ctx, db, place, contact_id, &lesson.id, since).await?;
    }
    Ok(())
}

pub async fn latest_attempt(db: &Db, place: &Place, contact_id: &str, lesson_id: &str) -> Result<Value, Error> {
    let sql = format!("SELECT {COLUMNS} FROM membership_attempts WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND lesson_id = $4 ORDER BY attempt DESC, created_at DESC LIMIT 1");
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(lesson_id)]).await?;
    let Some(a) = found.first().map(AttemptRow::from_row) else { return Ok(Value::Null) };
    Ok(json!({
        "attempt": a.attempt,
        "kind": a.kind,
        "status": a.status,
        "scorePercent": a.score_percent,
        "passed": a.passed,
        "comment": a.review_part("comment"),
        "reviewedAt": a.review_part("at"),
        "submittedAt": iso(a.created_at),
    }))
}

pub fn latest_attempt_schema() -> Schema {
    z::object([
        ("attempt", z::number().int()),
        ("kind", z::enumeration(&["quiz", "assignment"])),
        ("status", z::enumeration(&STATUSES)),
        ("scorePercent", z::number().int().nullable()),
        ("passed", z::boolean().nullable()),
        ("comment", z::string().nullable()),
        ("reviewedAt", z::string().nullable()),
        ("submittedAt", instant()),
    ])
}

fn attempt_state(a: &AttemptRow) -> Value {
    json!({ "status": a.status, "review": a.review, "passed": a.passed, "scorePercent": a.score_percent })
}

fn log_attempt(ctx: &Ctx, before: Option<&AttemptRow>, after: &AttemptRow) {
    ctx.activity.change(ChangeLine::new(
        ATTEMPT_LINE,
        after.id.clone(),
        before.map(|b| json_object(&attempt_state(b))),
        Some(json_object(&attempt_state(after))),
        before.map(|b| b.version),
        after.version,
    ));
}

pub struct AttemptUndo;

#[async_trait]
impl RecordUndoTarget for AttemptUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_attempts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, s: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let status = match s.get("status") {
            None | Some(Value::Null) => json!("submitted"),
            Some(v) => v.clone(),
        };
        let review = s.get("review").cloned().unwrap_or(Value::Null);
        let row = one(
            db,
            "UPDATE membership_attempts SET status = $4, review = $5::jsonb, updated_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::from(status), Param::json(&review)],
        )
        .await?;
        let row = row.ok_or_else(not_found)?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "lesson", input["lessonId"].as_str().unwrap_or(""), Find { lock: true, trash: false }).await?;
    let d = lesson_data(&before);
    let quiz = input.get("quiz").cloned().unwrap_or_else(|| d["quiz"].clone());
    let assignment = input.get("assignment").cloned().unwrap_or_else(|| d["assignment"].clone());
    let kind = if d["kind"] != "text" {
        d["kind"].clone()
    } else if !quiz.is_null() {
        json!("quiz")
    } else if !assignment.is_null() {
        json!("assignment")
    } else {
        d["kind"].clone()
    };
    let version = d["quizVersion"].as_f64().unwrap_or(0.0);
    let next_version = if same_value(&quiz_key(&quiz), &quiz_key(&d["quiz"])) { d["quizVersion"].clone() } else { madops_base::json::num(version + 1.0) };
    let mut next = d.clone();
    next["quiz"] = quiz.clone();
    next["quizVersion"] = next_version;
    next["assignment"] = assignment.clone();
    next["kind"] = kind;
    if same_value(&next, &d) {
        return Ok(kept(&ctx, json!({ "lessonId": before.id, "quiz": d["quiz"], "assignment": d["assignment"] })));
    }
    let after = update_object(db, &place, &before, ctx.now(), ObjectPatch { data: Some(next), ..ObjectPatch::default() }).await?;
    log_object(&ctx, Some(&before), &after);
    Ok(json!({ "lessonId": after.id, "quiz": quiz, "assignment": assignment }))
}

async fn submit(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "courses").await?;
    let contact_id = held_member_here(&ctx, db, &place, &[]).await?;
    let OpenedLesson { lesson, course, outline, .. } = open_lesson(&ctx, db, &place, &contact_id, input["lessonId"].as_str().unwrap_or("")).await?;
    let d = lesson_data(&lesson);
    let answers = input.get("answers");
    let kind = if answers.is_some() { "quiz" } else { "assignment" };
    if kind == "quiz" && d["quiz"].is_null() {
        return Err(invalid("answers", "This lesson has no quiz.").into());
    }
    if kind == "assignment" && d["assignment"].is_null() {
        return Err(invalid("fileIds", "This lesson has no assignment.").into());
    }
    let past = attempts_of(db, &place, &contact_id, &lesson.id, kind).await?;
    let mut score: Option<i64> = None;
    let mut passed: Option<bool> = None;
    let mut retakes_left: Option<i64> = None;
    if kind == "quiz" && !d["quiz"].is_null() {
        if past.iter().any(|a| a.passed == Value::Bool(true)) {
            return Err(invalid("answers", "You passed this quiz already.").into());
        }
        let left = quiz_tries_left(db, &place, &contact_id, &lesson.id, &d["quiz"]).await?;
        if left == 0 {
            return Err(forbidden(format!("You have no retakes left on this quiz ({} attempts). Ask the business for another try; the lesson after it stays locked until then.", past.len()), None).into());
        }
        let questions = d["quiz"]["questions"].as_array().cloned().unwrap_or_default();
        let right = questions.iter().map(plain_question).filter(|q| answered_right(q, answers.and_then(|a| a.get(&q.id)))).count();
        let percent = ((right as f64 / questions.len() as f64) * 100.0).round() as i64;
        let pass = percent as f64 >= d["quiz"]["passPercent"].as_f64().unwrap_or(0.0);
        score = Some(percent);
        passed = Some(pass);
        retakes_left = Some(if pass { 0 } else { left - 1 });
    }
    let handed = if kind == "quiz" {
        json!({ "answers": answers })
    } else {
        json!({ "fileIds": input.get("fileIds").cloned().unwrap_or(json!([])), "text": input.get("text").cloned().unwrap_or(json!("")) })
    };
    let sql = format!(
        "INSERT INTO membership_attempts (sub_account_id, account_id, id, contact_id, course_id, lesson_id, kind, attempt, answers, score_percent, passed, status, key_version, created_at, updated_at)\n         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10, $11, $12, $13, $14, $14) RETURNING {COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(uuidv7()),
            text(&contact_id),
            text(&course.id),
            text(&lesson.id),
            text(kind),
            Param::from(past.len() as i64 + 1),
            Param::json(&handed),
            Param::from(json!(score)),
            Param::from(json!(passed)),
            text(if kind == "quiz" { "marked" } else { "submitted" }),
            Param::from(if kind == "quiz" { d["quizVersion"].clone() } else { Value::Null }),
            at(ctx.now()),
        ],
    )
    .await?;
    let row = row.map(|r| AttemptRow::from_row(&r)).ok_or_else(|| Error::other("a new attempt came back empty"))?;
    log_attempt(&ctx, None, &row);
    if passed == Some(true) {
        event(&ctx, QUIZ_PASSED, Some(("contact", &contact_id)), json!({ "contactId": contact_id, "courseId": course.id, "lessonId": lesson.id, "scorePercent": score }));
        award(&ctx, db, &place, &contact_id, "quiz-passed", &lesson.id, AwardOptions::default()).await?;
        finish_lesson(&ctx, db, &place, &contact_id, &lesson, &outline, None).await?;
    }
    Ok(attempt_out(&row, retakes_left))
}

async fn hold_attempt_contact(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<(), Error> {
    let found = one(db, "SELECT contact_id FROM membership_attempts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    held_contacts(ctx, db, place, &[found.ok_or_else(not_found)?.string("contact_id")]).await?;
    Ok(())
}

async fn review(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    hold_attempt_contact(&ctx, db, &place, input["id"].as_str().unwrap_or("")).await?;
    let sql = format!("SELECT {COLUMNS} FROM membership_attempts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = 'assignment' FOR UPDATE");
    let before = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(input["id"].as_str().unwrap_or(""))]).await?.map(|r| AttemptRow::from_row(&r));
    let Some(before) = before else { return Err(not_found().into()) };
    require_contacts(&ctx, db, &place, std::slice::from_ref(&before.contact_id)).await?;
    let approve = input["approve"].as_bool().unwrap_or(false);
    let status = if approve { "approved" } else { "rejected" };
    let comment = input.get("comment").cloned().unwrap_or(Value::Null);
    let reviewed = json!({ "by": acting_user(&ctx.tenant).unwrap_or_else(|| ctx.tenant.principal.id.clone()), "comment": comment, "at": iso(ctx.now()) });
    if before.status == status && before.review_part("comment") == comment {
        return Ok(kept(&ctx, attempt_out(&before, None)));
    }
    let sql = format!("UPDATE membership_attempts SET status = $4, review = $5::jsonb, updated_at = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}");
    let after = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), text(status), Param::json(&reviewed), at(ctx.now())]).await?.map(|r| AttemptRow::from_row(&r));
    let Some(after) = after else { return Err(not_found().into()) };
    log_attempt(&ctx, Some(&before), &after);
    event(&ctx, ASSIGNMENT_REVIEWED, Some((ATTEMPT_LINE, &after.id)), json!({ "approved": approve }));
    if approve {
        event(&ctx, ASSIGNMENT_APPROVED, Some(("contact", &before.contact_id)), json!({ "contactId": before.contact_id, "courseId": before.course_id, "lessonId": before.lesson_id }));
    }
    let approved_at = before.review_part("at").as_str().filter(|_| !approve && before.status == "approved").and_then(date_parse);
    if approve || approved_at.is_some() {
        if let Some(lesson) = find_object(db, &place, "lesson", &before.lesson_id, Find::default()).await? {
            if let Some(course) = course_of_lesson(db, &place, &lesson).await? {
                finish_lesson(&ctx, db, &place, &before.contact_id, &lesson, &outline_of(db, &place, course).await?, approved_at).await?;
            }
        }
    }
    Ok(attempt_out(&after, None))
}

async fn tell(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": false, "skipped": skipped })));
    let sql = format!("SELECT {COLUMNS} FROM membership_attempts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3");
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(input["recordId"].as_str().unwrap_or(""))]).await?.map(|r| AttemptRow::from_row(&r));
    let Some(row) = row.filter(|r| r.status == "approved" || r.status == "rejected") else { return nothing("The homework is not reviewed now.") };
    let Some(lesson) = find_object(db, &place, "lesson", &row.lesson_id, Find::default()).await? else { return nothing("The lesson is gone.") };
    let comment = row.review_part("comment").as_str().map(|c| format!("\n\n{c}")).unwrap_or_default();
    let (subject, text) = if row.status == "approved" {
        ("server.portal.homeworkApprovedSubject", "server.portal.homeworkApproved")
    } else {
        ("server.portal.homeworkBackSubject", "server.portal.homeworkBack")
    };
    tell_member(&ctx, db, &place, &row.contact_id, |_, language| MemberEmail {
        purpose: HOMEWORK_PURPOSE,
        key: format!("homework-{}", input["eventId"].as_str().unwrap_or("")),
        subject: words::words(language, subject, &[("lesson", &lesson.name)]),
        text: words::words(language, text, &[("lesson", &lesson.name)]) + &comment,
        path: format!("/courses/{}/lessons/{}", row.course_id, row.lesson_id),
        button: "server.portal.homeworkAction",
    })
    .await
}

async fn allow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    hold_attempt_contact(&ctx, db, &place, input["id"].as_str().unwrap_or("")).await?;
    let sql = format!("SELECT {COLUMNS} FROM membership_attempts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = 'quiz' FOR UPDATE");
    let before = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(input["id"].as_str().unwrap_or(""))]).await?.map(|r| AttemptRow::from_row(&r));
    let Some(before) = before else { return Err(not_found().into()) };
    if before.passed == Value::Bool(true) {
        return Err(invalid("id", "They passed this quiz already.").into());
    }
    let quiz = lesson_data(&get_object(db, &place, "lesson", &before.lesson_id, Find::default()).await?)["quiz"].clone();
    if before.review_part("anotherTry") == Value::Bool(true) {
        return Ok(kept(&ctx, attempt_out(&before, Some(quiz_tries_left(db, &place, &before.contact_id, &before.lesson_id, &quiz).await?))));
    }
    let allowed = json!({ "by": acting_user(&ctx.tenant).unwrap_or_else(|| ctx.tenant.principal.id.clone()), "anotherTry": true, "at": iso(ctx.now()) });
    let sql = format!("UPDATE membership_attempts SET review = $4::jsonb, updated_at = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}");
    let after = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), Param::json(&allowed), at(ctx.now())]).await?.map(|r| AttemptRow::from_row(&r));
    let Some(after) = after else { return Err(not_found().into()) };
    log_attempt(&ctx, Some(&before), &after);
    Ok(attempt_out(&after, Some(quiz_tries_left(db, &place, &after.contact_id, &after.lesson_id, &quiz).await?)))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if let Some(contact_id) = input.get("contactId").and_then(Value::as_str) {
        require_contacts(&ctx, db, &place, &[contact_id.to_owned()]).await?;
    }
    let mut values: Vec<Param> = vec![text(&place.sub_account_id), text(&place.account_id)];
    let mut clauses: Vec<String> = Vec::new();
    for (column, key) in [("course_id", "courseId"), ("lesson_id", "lessonId"), ("contact_id", "contactId"), ("kind", "kind"), ("status", "status")] {
        let Some(value) = input.get(key).and_then(Value::as_str) else { continue };
        values.push(text(value));
        clauses.push(format!("AND {column} = ${}", values.len()));
    }
    let sql = format!("SELECT {COLUMNS} FROM membership_attempts WHERE sub_account_id = $1 AND account_id = $2 {} ORDER BY created_at DESC, id LIMIT 500", clauses.join(" "));
    let found: Vec<AttemptRow> = rows(db, &sql, &values).await?.iter().map(AttemptRow::from_row).collect();
    let ids: Vec<String> = found.iter().map(|a| a.contact_id.clone()).collect();
    let seen = visible_contacts(&ctx, db, &place, &ids).await?;
    let quizzes: Vec<String> = found.iter().filter(|a| a.kind == "quiz").map(|a| a.lesson_id.clone()).collect();
    let tries = quiz_tries(db, &place, &unique(&quizzes), &unique(&ids)).await?;
    let attempts: Vec<Value> = found
        .iter()
        .filter(|a| seen.contains(&a.contact_id))
        .map(|a| {
            let assignment = a.kind == "assignment";
            let part = |key: &str, fallback: Value| match a.answers.get(key) {
                None | Some(Value::Null) => fallback,
                Some(v) => v.clone(),
            };
            let left = tries.get(&(a.lesson_id.clone(), a.contact_id.clone())).filter(|t| a.kind == "quiz" && t.latest == a.attempt).map(|t| t.left);
            let mut out = attempt_out(a, left);
            out["courseId"] = json!(a.course_id);
            out["reviewedAt"] = a.review_part("at");
            out["submission"] = json!({
                "text": if assignment { part("text", json!("")) } else { Value::Null },
                "fileIds": if assignment { part("fileIds", json!([])) } else { json!([]) },
                "answers": if a.kind == "quiz" { part("answers", json!({})) } else { Value::Null },
            });
            out
        })
        .collect();
    Ok(json!({ "attempts": attempts }))
}

pub fn tools() -> Vec<Tool> {
    let update_tool = record_tool(Tool {
        name: "memberships.assessments.update",
        title: "Set a lesson's quiz or assignment",
        description: "Sets a lesson's quiz (questions with their right answers, a pass mark and how many retakes) or assignment (instructions), or takes either away (null). A question is the shared field shape (key, its id; label, the question; type choice for one right answer or checkbox for several; options, the choices) with correct, the indexes of the right options; the first shape (id, text, choices, answer: the right choice's index) is still taken and kept as written. A change to a quiz's questions or key applies to new attempts; past attempts keep the key they were marked with.",
        input: z::object([("lessonId", ID.clone()), ("quiz", quiz_input().nullable().optional()), ("assignment", assignment().nullable().optional())]),
        output: z::object([("lessonId", ID.clone()), ("quiz", quiz().nullable()), ("assignment", assignment().nullable())]),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: config_copy(),
        examples: vec![json!({
            "lessonId": EXAMPLE_ID,
            "quiz": {
                "questions": [
                    { "key": "q1", "label": "How many breaths?", "type": "choice", "options": ["One", "Two"], "correct": [1] },
                    { "key": "q2", "label": "Which help balance?", "type": "checkbox", "options": ["A wide stance", "Holding your breath", "A fixed gaze"], "correct": [0, 2] }
                ],
                "passPercent": 80,
                "retakes": 2
            }
        })],
        handler: handler(update),
        ..Tool::default()
    });
    let submit_tool = record_tool(Tool {
        name: "memberships.assessments.submit",
        title: "Submit a quiz or an assignment",
        description: "A Member answers a lesson's quiz (marked at once against its key: passed at its pass mark, which completes the lesson; refused once no retakes are left, saying how to ask for more) or submits its assignment (files and text) for staff to review. Only while the lesson is open to them.",
        input: z::object([("lessonId", ID.clone()), ("answers", quiz_answers().optional()), ("fileIds", z::array(ID.clone()).max(10).optional()), ("text", z::string().max(20_000).optional())]),
        output: attempt_out_schema(),
        tables: vec!["membership_attempts", "membership_points", "membership_progress", "membership_completions", "membership_certificates"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An attempt stays counted; staff can allow another try with memberships.attempts.allow."),
        permission: permission(RoleAction::Create),
        principals: MEMBER.to_vec(),
        includes: vec!["contacts.get"],
        copy: member_data(),
        examples: vec![json!({ "lessonId": EXAMPLE_ID, "answers": { "q1": 1 } })],
        handler: handler(submit),
        ..Tool::default()
    });
    let review_tool = record_tool(Tool {
        name: "memberships.assignments.review",
        title: "Review an assignment",
        description: "Staff approve a Member's submitted assignment (with a comment the Member sees; it completes the lesson, and one waiting on it opens) or send it back, which takes an earlier approval back with the lesson and course it completed. Undo puts it back in review.",
        input: z::object([("id", ID.clone()), ("approve", z::boolean()), ("comment", z::string().max(5000).optional())]),
        output: attempt_out_schema(),
        tables: vec!["membership_attempts", "membership_points", "membership_progress", "membership_completions", "membership_certificates"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        includes: vec!["contacts.get"],
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "approve": true, "comment": "Lovely work" })],
        handler: handler(review),
        ..Tool::default()
    });
    let tell_tool = record_tool(Tool {
        name: "memberships.assignments.tell",
        title: "Tell a Member their assignment was reviewed",
        description: "The platform's own job: once staff approve a Member's assignment or send it back, sends that Member one email saying so, with the comment and a link to the lesson, in its own informational category (portal homework) they can turn off; once per review.",
        input: event_job_input(),
        output: z::object([("sent", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        on_events: vec![ASSIGNMENT_REVIEWED],
        when_paused: Some(WhenPaused::Hold),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ASSIGNMENT_REVIEWED, "recordKind": ATTEMPT_LINE, "recordId": EXAMPLE_ID })],
        handler: handler(tell),
        ..Tool::default()
    });
    let allow_tool = record_tool(Tool {
        name: "memberships.attempts.allow",
        title: "Allow another try at a quiz",
        description: "Staff give one Member one more try at a quiz they did not pass, by the attempt it follows (id); each attempt can be followed by one extra try. Other Members' tries are unchanged. Undo takes the extra try back.",
        input: z::object([("id", ID.clone())]),
        output: attempt_out_schema(),
        tables: vec!["membership_attempts"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(allow),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.attempts.list",
        title: "List quiz attempts and assignments",
        description: "Members' quiz attempts and submitted assignments, newest first, for staff to review: each with its Member, course and lesson, its score or review, how many tries they have left at a quiz (retakesLeft, on their latest attempt), and what was handed in (an assignment's text and files, a quiz's answers). Narrow it by course, lesson, Member, kind or status (submitted: assignments waiting for review). Only Members whose Contact the caller's Role shows them are listed.",
        input: z::object([
            ("courseId", ID.clone().optional()),
            ("lessonId", ID.clone().optional()),
            ("contactId", ID.clone().optional()),
            ("kind", z::enumeration(&["quiz", "assignment"]).optional()),
            ("status", z::enumeration(&STATUSES).optional()),
        ]),
        output: z::object([(
            "attempts",
            z::array(attempt_out_schema().extend([
                ("courseId", ID.clone()),
                ("reviewedAt", z::string().nullable()),
                (
                    "submission",
                    z::object([
                        ("text", z::string().nullable()),
                        ("fileIds", z::array(ID.clone())),
                        ("answers", z::record(z::string(), z::union(vec![z::number().int(), z::array(z::number().int())])).nullable()),
                    ]),
                ),
            ])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: member_data(),
        examples: vec![json!({}), json!({ "kind": "assignment", "status": "submitted" })],
        handler: handler(list),
        ..Tool::default()
    });
    vec![update_tool, submit_tool, review_tool, tell_tool, allow_tool, list_tool]
}

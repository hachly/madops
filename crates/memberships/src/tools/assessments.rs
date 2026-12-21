// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::same_value;
use madops_base::kit::uuidv7;
use madops_base::record::state::Restored;
use madops_base::record::util::acting_user;
use madops_base::record::{EXAMPLE_ID, Place, RecordUndoTarget, db_of, forbidden, invalid, json_object, not_found, one, place_of, record_tool, rows, text};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::common::{ID, MEMBER, instant, require_contacts, visible_contacts};
use super::learn::{OpenedLesson, open_lesson};
use super::portal::member_part;
use crate::access::member_here;
use crate::courses::{answered_right, assignment, lesson_data, plain_question, quiz, quiz_answers, quiz_input, quiz_key};
use crate::points::{AwardOptions, award};
use crate::store::{Find, MEMBERSHIPS, ObjectPatch, config_copy, get_object, log_object, member_data, update_object};
use crate::util::{at, big, event, iso, ms_of};

pub const QUIZ_PASSED: &str = "memberships.quiz.passed";
pub const ASSIGNMENT_APPROVED: &str = "memberships.assignment.approved";
pub const ATTEMPT_LINE: &str = "membership-attempt";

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
    let contact_id = member_here(&ctx, db, &place).await?;
    let OpenedLesson { lesson, course, .. } = open_lesson(&ctx, db, &place, &contact_id, input["lessonId"].as_str().unwrap_or("")).await?;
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
        let allowed = d["quiz"]["retakes"].as_i64().unwrap_or(0) + 1;
        if past.len() as i64 >= allowed {
            return Err(forbidden(format!("You have no retakes left on this quiz ({allowed} attempts). Ask the business for another try; the lesson after it stays locked until then."), None).into());
        }
        let questions = d["quiz"]["questions"].as_array().cloned().unwrap_or_default();
        let right = questions.iter().map(plain_question).filter(|q| answered_right(q, answers.and_then(|a| a.get(&q.id)))).count();
        let percent = ((right as f64 / questions.len() as f64) * 100.0).round() as i64;
        let pass = percent as f64 >= d["quiz"]["passPercent"].as_f64().unwrap_or(0.0);
        score = Some(percent);
        passed = Some(pass);
        retakes_left = Some(if pass { 0 } else { allowed - past.len() as i64 - 1 });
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
    }
    Ok(attempt_out(&row, retakes_left))
}

async fn review(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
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
    if approve {
        event(&ctx, ASSIGNMENT_APPROVED, Some(("contact", &before.contact_id)), json!({ "contactId": before.contact_id, "courseId": before.course_id, "lessonId": before.lesson_id }));
    }
    Ok(attempt_out(&after, None))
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
    let attempts: Vec<Value> = found
        .iter()
        .filter(|a| seen.contains(&a.contact_id))
        .map(|a| {
            let assignment = a.kind == "assignment";
            let part = |key: &str, fallback: Value| match a.answers.get(key) {
                None | Some(Value::Null) => fallback,
                Some(v) => v.clone(),
            };
            let mut out = attempt_out(a, None);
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

fn permission(action: RoleAction) -> Permission {
    Permission { module: MEMBERSHIPS, action }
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
        description: "A Member answers a lesson's quiz (marked at once against its key: passed at its pass mark; refused once no retakes are left, saying how to ask for more) or submits its assignment (files and text) for staff to review. Only while the lesson is open to them.",
        input: z::object([("lessonId", ID.clone()), ("answers", quiz_answers().optional()), ("fileIds", z::array(ID.clone()).max(10).optional()), ("text", z::string().max(20_000).optional())]),
        output: attempt_out_schema(),
        tables: vec!["membership_attempts", "membership_points"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An attempt stays counted; staff can allow more retakes."),
        permission: permission(RoleAction::Create),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "lessonId": EXAMPLE_ID, "answers": { "q1": 1 } })],
        handler: handler(submit),
        ..Tool::default()
    });
    let review_tool = record_tool(Tool {
        name: "memberships.assignments.review",
        title: "Review an assignment",
        description: "Staff approve a Member's submitted assignment (with a comment the Member sees; a lesson waiting on it opens) or send it back. Undo puts it back in review.",
        input: z::object([("id", ID.clone()), ("approve", z::boolean()), ("comment", z::string().max(5000).optional())]),
        output: attempt_out_schema(),
        tables: vec!["membership_attempts"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "approve": true, "comment": "Lovely work" })],
        handler: handler(review),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.attempts.list",
        title: "List quiz attempts and assignments",
        description: "Members' quiz attempts and submitted assignments, newest first, for staff to review: each with its Member, course and lesson, its score or review, and what was handed in (an assignment's text and files, a quiz's answers). Narrow it by course, lesson, Member, kind or status (submitted: assignments waiting for review). Only Members whose Contact the caller's Role shows them are listed.",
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
    vec![update_tool, submit_tool, review_tool, list_tool]
}

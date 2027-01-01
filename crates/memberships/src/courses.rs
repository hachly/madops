// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::{Place, rows, text};
use madops_base::shared::form_fields::fields_for;
use madops_base::shared::js;
use madops_base::z;
use madops_base::z::{Issue, PathItem, Schema};
use serde_json::{Value, json};

use crate::store::{ListOptions, ObjectRow, list_objects};
use crate::util::spread;

pub const LESSON_KINDS: [&str; 7] = ["video", "audio", "text", "file", "page", "quiz", "assignment"];

pub fn release() -> Schema {
    z::discriminated_union(
        "kind",
        vec![
            z::object([("kind", z::literal("immediate"))]),
            z::object([("kind", z::literal("date")), ("at", z::bounded_offset_instant())]),
            z::object([("kind", z::literal("days")), ("days", z::number().int().min(0).max(3650))]),
            z::object([("kind", z::literal("after-previous"))]),
            z::object([
                ("kind", z::literal("after-lesson")),
                ("lessonId", z::uuid()),
                ("needs", z::enumeration(&["complete", "quiz-passed", "assignment-approved"]).default("complete")),
            ]),
        ],
    )
}

pub const QUIZ_TYPES: [&str; 2] = ["choice", "checkbox"];
const MAX_CHOICES: i64 = 10;

pub fn field_question() -> Schema {
    fields_for(&QUIZ_TYPES).pick(&["type"]).extend([
        ("key", z::string().min(1).max(40)),
        ("label", z::string().max(2000)),
        ("options", z::array(z::string().max(500))),
        ("correct", z::array(z::number().int())),
    ])
}

pub fn choice_question() -> Schema {
    z::object([
        ("id", z::string().min(1).max(40)),
        ("text", z::string().min(1).max(2000)),
        ("choices", z::array(z::string().min(1).max(500)).min(2).max(MAX_CHOICES as usize)),
        ("answer", z::number().int().min(0).max((MAX_CHOICES - 1) as f64)),
    ])
}

pub fn question() -> Schema {
    z::union(vec![field_question(), choice_question()])
}

pub fn quiz_answer() -> Schema {
    z::union(vec![z::number().int().min(0).max((MAX_CHOICES - 1) as f64), z::array(z::number().int().min(0).max((MAX_CHOICES - 1) as f64)).max(MAX_CHOICES as usize)])
}

pub fn quiz_answers() -> Schema {
    z::record(z::string().max(40), quiz_answer())
}

pub fn quiz() -> Schema {
    z::object([
        ("questions", z::array(question()).min(1).max(100)),
        ("passPercent", z::number().int().min(0).max(100).default(80)),
        ("retakes", z::number().int().min(0).max(100).default(2)),
    ])
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlainQuestion {
    pub id: String,
    pub text: String,
    pub choices: Vec<String>,
    pub multiple: bool,
    pub correct: Vec<i64>,
}

impl PlainQuestion {
    pub fn to_json(&self) -> Value {
        json!({ "id": self.id, "text": self.text, "choices": self.choices, "multiple": self.multiple, "correct": self.correct })
    }
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|a| a.iter().map(|v| v.as_str().unwrap_or("").to_owned()).collect()).unwrap_or_default()
}

fn ints(value: Option<&Value>) -> Vec<i64> {
    value.and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_f64()).map(|f| f as i64).collect()).unwrap_or_default()
}

fn sorted_unique(values: &[i64]) -> Vec<i64> {
    let mut out = values.to_vec();
    out.sort_unstable();
    out.dedup();
    out
}

pub fn is_field_question(q: &Value) -> bool {
    q.get("key").is_some()
}

pub fn plain_question(q: &Value) -> PlainQuestion {
    if is_field_question(q) {
        return PlainQuestion {
            id: q.get("key").and_then(Value::as_str).unwrap_or("").to_owned(),
            text: q.get("label").and_then(Value::as_str).unwrap_or("").to_owned(),
            choices: strings(q.get("options")),
            multiple: q.get("type").and_then(Value::as_str) == Some("checkbox"),
            correct: sorted_unique(&ints(q.get("correct"))),
        };
    }
    PlainQuestion {
        id: q.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
        text: q.get("text").and_then(Value::as_str).unwrap_or("").to_owned(),
        choices: strings(q.get("choices")),
        multiple: false,
        correct: vec![q.get("answer").and_then(Value::as_f64).map_or(0, |f| f as i64)],
    }
}

pub fn quiz_questions(quiz: &Value) -> Vec<Value> {
    quiz.get("questions").and_then(Value::as_array).cloned().unwrap_or_default()
}

pub fn quiz_key(quiz: &Value) -> Value {
    if quiz.is_null() {
        return Value::Null;
    }
    json!({
        "questions": quiz_questions(quiz).iter().map(|q| plain_question(q).to_json()).collect::<Vec<_>>(),
        "passPercent": quiz.get("passPercent").cloned().unwrap_or(Value::Null),
        "retakes": quiz.get("retakes").cloned().unwrap_or(Value::Null),
    })
}

pub fn answered_right(q: &PlainQuestion, given: Option<&Value>) -> bool {
    let picked: Vec<i64> = match given {
        None => return false,
        Some(Value::Number(n)) => vec![n.as_f64().unwrap_or(0.0) as i64],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_f64).map(|f| f as i64).collect(),
        Some(_) => return false,
    };
    let picked = sorted_unique(&picked);
    if !q.multiple && picked.len() != 1 {
        return false;
    }
    picked.len() == q.correct.len() && picked.iter().zip(q.correct.iter()).all(|(p, c)| p == c)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

pub fn quiz_problems(quiz: &Value, at: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (i, q) in quiz_questions(quiz).iter().enumerate() {
        let path = format!("{at}.questions.{i}");
        let plain = plain_question(q);
        let field = is_field_question(q);
        let n = i + 1;
        if seen.contains(&plain.id) {
            out.push(Problem { path: format!("{path}.{}", if field { "key" } else { "id" }), message: format!("Two questions have the id \"{}\".", plain.id) });
        }
        seen.insert(plain.id.clone());
        if field {
            let options = strings(q.get("options"));
            let correct = ints(q.get("correct"));
            let kind = q.get("type").and_then(Value::as_str).unwrap_or("");
            if js::trim(q.get("label").and_then(Value::as_str).unwrap_or("")).is_empty() {
                out.push(Problem { path: format!("{path}.label"), message: format!("Question {n} needs its words.") });
            }
            if options.len() < 2 {
                out.push(Problem { path: format!("{path}.options"), message: format!("Question {n} needs at least two choices.") });
            }
            if options.len() as i64 > MAX_CHOICES {
                out.push(Problem { path: format!("{path}.options"), message: format!("A question has at most {MAX_CHOICES} choices; question {n} has {}.", options.len()) });
            }
            if options.iter().any(|o| js::trim(o).is_empty()) {
                out.push(Problem { path: format!("{path}.options"), message: format!("Question {n} has an empty choice.") });
            }
            if correct.iter().any(|c| *c < 0 || *c >= options.len() as i64) {
                out.push(Problem { path: format!("{path}.correct"), message: format!("Question {n}'s right answer must be one of its choices.") });
            } else if kind == "choice" && plain.correct.len() != 1 {
                out.push(Problem { path: format!("{path}.correct"), message: format!("Mark the one right answer of question {n}.") });
            } else if kind == "checkbox" && plain.correct.is_empty() {
                out.push(Problem { path: format!("{path}.correct"), message: format!("Mark the right answers of question {n}.") });
            }
        } else {
            let answer = q.get("answer").and_then(Value::as_f64).unwrap_or(0.0) as i64;
            if answer >= strings(q.get("choices")).len() as i64 {
                out.push(Problem { path: format!("{path}.answer"), message: "The right answer must be one of the choices.".to_owned() });
            }
        }
    }
    out
}

pub fn quiz_input() -> Schema {
    quiz().super_refine(|value, ctx| {
        for problem in quiz_problems(value, "") {
            let mut issue = Issue::custom(problem.message);
            for part in problem.path.split('.').filter(|p| !p.is_empty()) {
                issue = match part.parse::<usize>() {
                    Ok(i) if part.bytes().all(|b| b.is_ascii_digit()) => issue.at(PathItem::Index(i)),
                    _ => issue.at(PathItem::Key(part.to_owned())),
                };
            }
            ctx.add_issue(issue);
        }
    })
}

pub fn assignment() -> Schema {
    z::object([("instructions", z::string().max(10_000).default(""))])
}

pub fn default_course() -> Value {
    json!({ "description": "", "coverUrl": null, "comments": true, "autoAdvance": true, "certificateTemplateId": null, "badgeIds": [] })
}

pub fn default_module() -> Value {
    json!({ "release": { "kind": "immediate" } })
}

pub fn default_lesson() -> Value {
    json!({ "kind": "text", "body": "", "videoId": null, "fileIds": [], "pageId": null, "release": { "kind": "immediate" }, "quiz": null, "quizVersion": 1, "assignment": null })
}

pub fn course_data(row: &ObjectRow) -> Value {
    spread(&default_course(), &row.data)
}

pub fn module_data(row: &ObjectRow) -> Value {
    spread(&default_module(), &row.data)
}

pub fn lesson_data(row: &ObjectRow) -> Value {
    spread(&default_lesson(), &row.data)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    pub course: ObjectRow,
    pub modules: Vec<ObjectRow>,
    pub lessons: Vec<ObjectRow>,
}

pub async fn outline_of(db: &Db, place: &Place, course: ObjectRow) -> Result<Outline, Error> {
    let modules = list_objects(db, place, "module", ListOptions::parents(vec![course.id.clone()])).await?;
    let mut lessons = if modules.is_empty() { Vec::new() } else { list_objects(db, place, "lesson", ListOptions::parents(modules.iter().map(|m| m.id.clone()).collect())).await? };
    let order: BTreeMap<String, usize> = modules.iter().enumerate().map(|(i, m)| (m.id.clone(), i)).collect();
    let index = |row: &ObjectRow| order.get(row.parent_id.as_deref().unwrap_or("")).copied().unwrap_or(0);
    lessons.sort_by(|a, b| index(a).cmp(&index(b)).then(a.position.cmp(&b.position)).then(a.created_at.cmp(&b.created_at)));
    Ok(Outline { course, modules, lessons })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemberProgress {
    pub completed: BTreeMap<String, i64>,
    pub unlocked_early: BTreeSet<String>,
    pub positions: BTreeMap<String, i64>,
    pub passed_quizzes: BTreeSet<String>,
    pub approved_assignments: BTreeSet<String>,
}

pub const TO_FINISH: [&str; 2] = ["quiz", "assignment"];

impl MemberProgress {
    pub fn to_finish(&self, lesson: &ObjectRow) -> Vec<&'static str> {
        let d = lesson_data(lesson);
        TO_FINISH.into_iter().zip([&self.passed_quizzes, &self.approved_assignments]).filter(|(part, done)| !d[*part].is_null() && !done.contains(&lesson.id)).map(|(part, _)| part).collect()
    }
}

pub async fn progress_of(db: &Db, place: &Place, contact_id: &str, course_ids: &[String]) -> Result<MemberProgress, Error> {
    let mut progress = MemberProgress::default();
    if course_ids.is_empty() {
        return Ok(progress);
    }
    let params = [text(&place.sub_account_id), text(&place.account_id), text(contact_id), Param::array(course_ids)];
    let found = rows(
        db,
        "SELECT lesson_id, completed_at, unlocked_early_at, position_seconds FROM membership_progress WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND course_id = ANY ($4::uuid[])",
        &params,
    )
    .await?;
    let attempts = rows(
        db,
        "SELECT lesson_id, kind, passed, status FROM membership_attempts WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND course_id = ANY ($4::uuid[])",
        &params,
    )
    .await?;
    for p in &found {
        let lesson = p.string("lesson_id");
        if let Some(done) = p.ms("completed_at") {
            progress.completed.insert(lesson.clone(), done);
        }
        if p.ms("unlocked_early_at").is_some() {
            progress.unlocked_early.insert(lesson.clone());
        }
        progress.positions.insert(lesson, p.i64("position_seconds").unwrap_or(0));
    }
    for a in &attempts {
        let lesson = a.string("lesson_id");
        let kind = a.string("kind");
        if kind == "quiz" && a.bool("passed") == Some(true) {
            progress.passed_quizzes.insert(lesson.clone());
        }
        if kind == "assignment" && a.string("status") == "approved" {
            progress.approved_assignments.insert(lesson);
        }
    }
    Ok(progress)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LessonState {
    pub open: bool,
    pub opens_at: Option<i64>,
    pub waiting_for: Option<String>,
}

impl LessonState {
    fn open() -> Self {
        Self { open: true, opens_at: None, waiting_for: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LessonStates(pub Vec<(String, LessonState)>);

impl LessonStates {
    pub fn get(&self, id: &str) -> Option<&LessonState> {
        self.0.iter().find(|(k, _)| k == id).map(|(_, v)| v)
    }
}

fn lesson_name(outline: &Outline, id: &str) -> Option<String> {
    outline.lessons.iter().find(|l| l.id == id).map(|l| l.name.clone())
}

fn rule_state(rule: &Value, at: i64, since: Option<i64>, previous: Option<&str>, outline: &Outline, progress: &MemberProgress) -> LessonState {
    match rule.get("kind").and_then(Value::as_str).unwrap_or("immediate") {
        "date" => {
            let when = rule.get("at").and_then(Value::as_str).and_then(date_parse);
            match when {
                Some(w) if w > at => LessonState { open: false, opens_at: Some(w), waiting_for: Some(format!("opens on {}", iso_ms(w))) },
                _ => LessonState::open(),
            }
        }
        "days" => {
            let from = since.unwrap_or(at);
            let days = rule.get("days").and_then(Value::as_f64).unwrap_or(0.0) as i64;
            let when = from + days * 86_400_000;
            if when <= at {
                LessonState::open()
            } else {
                LessonState { open: false, opens_at: Some(when), waiting_for: Some(format!("opens {days} days after access began, on {}", iso_ms(when))) }
            }
        }
        "after-previous" => match previous {
            None => LessonState::open(),
            Some(p) if progress.completed.contains_key(p) => LessonState::open(),
            Some(p) => {
                let name = lesson_name(outline, p).unwrap_or_else(|| "the previous lesson".to_owned());
                LessonState { open: false, opens_at: None, waiting_for: Some(format!("opens once \"{name}\" is complete")) }
            }
        },
        "after-lesson" => {
            let lesson_id = rule.get("lessonId").and_then(Value::as_str).unwrap_or("");
            let Some(lesson) = outline.lessons.iter().find(|l| l.id == lesson_id) else { return LessonState::open() };
            let gone = |part: &str| lesson_data(lesson)[part].is_null();
            let (done, what) = match rule.get("needs").and_then(Value::as_str).unwrap_or("complete") {
                "quiz-passed" => (gone("quiz") || progress.passed_quizzes.contains(lesson_id), "its quiz is passed"),
                "assignment-approved" => (gone("assignment") || progress.approved_assignments.contains(lesson_id), "its assignment is approved"),
                _ => (progress.completed.contains_key(lesson_id), "it is complete"),
            };
            if done { LessonState::open() } else { LessonState { open: false, opens_at: None, waiting_for: Some(format!("opens once \"{}\": {what}", lesson.name)) } }
        }
        _ => LessonState::open(),
    }
}

pub fn lesson_states(outline: &Outline, progress: &MemberProgress, at: i64, since: Option<i64>) -> LessonStates {
    let mut states = Vec::new();
    let mut previous: Option<String> = None;
    for lesson in &outline.lessons {
        if progress.unlocked_early.contains(&lesson.id) {
            states.push((lesson.id.clone(), LessonState::open()));
            previous = Some(lesson.id.clone());
            continue;
        }
        let module = outline.modules.iter().find(|m| Some(&m.id) == lesson.parent_id.as_ref());
        let module_rule = module.map_or_else(|| json!({ "kind": "immediate" }), |m| module_data(m).get("release").cloned().unwrap_or(Value::Null));
        let own = lesson_data(lesson).get("release").cloned().unwrap_or(Value::Null);
        let first = rule_state(&module_rule, at, since, previous.as_deref(), outline, progress);
        let second = if first.open { rule_state(&own, at, since, previous.as_deref(), outline, progress) } else { first };
        states.push((lesson.id.clone(), second));
        previous = Some(lesson.id.clone());
    }
    LessonStates(states)
}

pub fn check_waits_on_earlier(outline: &Outline, lesson_or_module_id: &str, rule: &Value) -> Option<&'static str> {
    if rule.get("kind").and_then(Value::as_str) != Some("after-lesson") {
        return None;
    }
    let lesson_id = rule.get("lessonId").and_then(Value::as_str).unwrap_or("");
    let Some(index) = outline.lessons.iter().position(|l| l.id == lesson_id) else { return Some("That lesson is not in this course.") };
    let target = outline.lessons.iter().position(|l| l.id == lesson_or_module_id);
    let first_of_module = outline.lessons.iter().position(|l| l.parent_id.as_deref() == Some(lesson_or_module_id));
    let at = target.or(first_of_module);
    if let Some(at) = at {
        if index >= at {
            return Some("A lesson can wait only for an earlier one in the course.");
        }
    }
    if at.is_none() && outline.modules.iter().any(|m| m.id == lesson_or_module_id) {
        let mod_index = outline.modules.iter().position(|m| m.id == lesson_or_module_id).map_or(-1, |i| i as i64);
        let lesson_module = outline.modules.iter().position(|m| Some(&m.id) == outline.lessons[index].parent_id.as_ref()).map_or(-1, |i| i as i64);
        if lesson_module >= mod_index {
            return Some("A lesson can wait only for an earlier one in the course.");
        }
    }
    None
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, CallResult, Caller, ChangeLine, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param, Row, TxOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::{date_parse, truthy};
use madops_base::json::{iso_ms, same_value};
use madops_base::record::schemas::ID;
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::util::{acting_user, json_object};
use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, Place, changed, db_of, invalid, not_found, one, place_of, record_tool, rows};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::shared::js;
use madops_base::shared::money::{Money, format_currency_en};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CostEstimate, GuidePrice, Permission, RoleAction, Spends, Tool, UndoRule, handler};
use madops_base::visibility::RecordVisibility;
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform, params};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::ai_draft::{DRAFT, ModelAsk, Turn, answer_json, ask_model, ask_model_by, draft_cost, draft_estimate, draft_refusal, hold_run, release_run};
use crate::deps::{Deps, deps, now_iso, project_out};
use crate::format::{Files, PROJECT_TYPES, Problem, SITE_FILE, SITE_PATH, page_path, site_of, write_json};
use crate::library::{Library, library};
use crate::new_project::{NewProject, brand_styles, insert_new_project, require_site_room};
use crate::page_draft::{
    BriefPage, Drafted, ImageWant, PageBrief, PageGoal, Sends, calendar_by_words, drafted_of, gaps_of, image_wants, kind_of, minutes_said, outline_for, outline_schema, page_brief, page_nodes, placeholders_in, promises_in, review_brief, sections_schema, sends_nothing, shaped, with_length,
    without_promises,
};
use crate::save::{SaveOptions, checked, refuse, save_files};
use crate::schemas::{instant, project};
use crate::starters::start_files;
use crate::store::{LoadOptions, MODULE, PROJECT_KIND, ProjectTarget, draft_of, load_project, require_project, state_of};
use crate::studio_run::{AskOptions, StudioState, ask_studio, empty_answer, is_studio, judge_studio, prepare_studio, studio_ask, studio_progress, studio_turn};
use crate::tools::editor::{MadeFor, check_locks, project_of_input};

const GENERATED_TYPES: [&str; 4] = ["website", "funnel", "store", "blog"];
const MEDIA: &str = "ai.media.generate";
const MOST_IMAGES: usize = 4;
const REQUEST_MS: i64 = 25_000;
const STUDIO_MODEL_MS: i64 = 150_000;
const STUDIO_CLAIM_MS: i64 = 200_000;
const STUDIO_RESCUE_MS: i64 = STUDIO_CLAIM_MS + 10_000;
const LEASE_MS: i64 = 20_000;
const RENEW_MS: u64 = 5_000;
const RESCUE_MS: i64 = LEASE_MS + 2_000;
const MOST_TRIES: i64 = 4;
const BACKOFF_MS: [i64; 4] = [15_000, 45_000, 120_000, 240_000];
const PICTURE_TRIES: i64 = 3;
const LOCK_WAIT_MS: i64 = 60_000;
const MOST_RUNNING: i64 = 3;
pub const STEP_TOOL: &str = "sites.generations.step";
const FINISH_TOOL: &str = "sites.generations.finish";
const PICTURE_TOOL: &str = "sites.generations.picture";
const ANSWER_TOOL: &str = "sites.generations.answer";
const EDITOR_GENERATION: &str = "sites.editor.generation";
const STUDIO_RUN: &str = "sites.studio.run";
const SETTLE: &str = "ai.turns.settle";
const FINISH_BY_MS: i64 = 20_000;
const STEP_DUE: &str = "sites.generation.step";
pub const GENERATION_KIND: &str = "sites-generation";
const SIGNUP_FORM: &str = "pending-signup";
const CONTACT_FORM: &str = "pending-contact";
const SYSTEM_FONT: &str = "system-ui, -apple-system, Segoe UI, Roboto, Helvetica Neue, Arial, sans-serif";
const PLAIN_FONT: &str = "Helvetica, Arial, sans-serif";
const PAGE_STATES: [&str; 6] = ["waiting", "writing", "written", "reviewing", "done", "failed"];
const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

fn step_key(id: &str) -> String {
    format!("sites.generation:{id}")
}

static BOOKS_AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)^(?:book|booking|bookings|appointments?|consultations?|consult|discovery call|strategy call|sessions?|check-up|visit)\b").expect("books"));
static FREE_AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)^(?:free|complimentary)\b").expect("free"));
static FREE_PLAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)\bno (?:charge|cost)\b|\bat no cost\b|\bwithout charge\b").expect("free plain"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("{JS_SPACE}+")).expect("spaces"));
static TAIL_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("{JS_SPACE}+[^\\t\\n\\x0B\\x0C\\r \\x{{A0}}\\x{{1680}}\\x{{2000}}-\\x{{200A}}\\x{{2028}}\\x{{2029}}\\x{{202F}}\\x{{205F}}\\x{{3000}}\\x{{FEFF}}]*$")).expect("tail word"));
static CONTROLS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}]").expect("controls"));
static SLASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/+").expect("slashes"));
static UNSAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9/._~-]+").expect("unsafe"));
static DOUBLE_SLASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/+").expect("double slash"));
static EDGES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[-/]+|[-/]+$").expect("edges"));
static BOOK_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(https?://[^/]+)?/book/").expect("book link"));
static SENTENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^.!?]+[.!?]*").expect("sentence"));
static NOTHING_SAID: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("^{JS_SPACE}*Nothing was (?:kept|charged|saved)(?-u:\\b)")).expect("nothing said"));
static LAST_STOP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!]?$").expect("last stop"));
static PICTURES_NOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]+) of ([0-9]+) pictures could not be made \(").expect("pictures note"));

fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn starts(text: &str) -> impl Iterator<Item = (Option<char>, &str)> {
    text.char_indices().map(move |(i, _)| (text[..i].chars().next_back(), &text[i..]))
}

fn books(prompt: &str) -> bool {
    starts(prompt).any(|(before, rest)| !before.is_some_and(|c| c == '-' || word_char(c)) && BOOKS_AT.is_match(rest))
}

fn feel_before(text: &str, at: usize) -> bool {
    let head = &text[..at];
    if head.len() < 5 || !head.is_char_boundary(head.len() - 5) || !head[head.len() - 5..].eq_ignore_ascii_case("feel ") {
        return false;
    }
    !head[..head.len() - 5].chars().next_back().is_some_and(word_char)
}

fn free(words: &str) -> bool {
    let lead = words.char_indices().any(|(i, _)| {
        let before = words[..i].chars().next_back();
        !before.is_some_and(|c| c == '-' || word_char(c)) && !feel_before(words, i) && FREE_AT.is_match(&words[i..])
    });
    lead || FREE_PLAIN.is_match(words)
}

static SAID_PAGES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(one|single|1|two|2|three|3|four|4|five|5|six|6|seven|7|eight|8)[- ]pages?(?:[- ](?:web ?site|site|funnel)\b|\s*[.:;!]|\s*$)").expect("said pages"));

fn said_pages(prompt: &str) -> Option<i64> {
    let said = SAID_PAGES.captures(prompt)?;
    let words = ["one", "two", "three", "four", "five", "six", "seven", "eight"];
    let word = said[1].to_lowercase();
    if word == "single" {
        return Some(1);
    }
    word.parse::<i64>().ok().or_else(|| words.iter().position(|w| *w == word).map(|at| at as i64 + 1))
}

fn pages_for(type_: &str, pages: Option<i64>, prompt: &str) -> i64 {
    pages.or_else(|| said_pages(prompt)).unwrap_or(if type_ == "funnel" { if books(prompt) { 3 } else { 2 } } else { 4 })
}

fn price_text(amount_micros: f64, currency: &str) -> String {
    let amount = amount_micros / 1_000_000.0;
    format_currency_en(amount, currency).unwrap_or_else(|| format!("{} {currency}", crate::store_serve::to_fixed(amount, 2)))
}

fn images_for(pages: i64) -> i64 {
    (MOST_IMAGES as i64).min(2 * pages)
}

fn address_from(said: &Value, index: usize, taken: &mut BTreeSet<String>) -> String {
    let raw = said.as_str().unwrap_or("");
    let mut path = if index == 0 {
        "/".to_owned()
    } else {
        let lower = js::to_lower(raw);
        let a = SLASHES.replace(&lower, "");
        let b = UNSAFE.replace_all(&a, "-");
        let c = DOUBLE_SLASH.replace_all(&b, "/");
        format!("/{}", EDGES.replace_all(&c, ""))
    };
    if !SITE_PATH.is_match(&path) || (path == "/" && index > 0) {
        path = format!("/page-{}", index + 1);
    }
    let mut unique = path.clone();
    let mut n = 2;
    while taken.contains(&unique) {
        unique = format!("{path}-{n}");
        n += 1;
    }
    taken.insert(unique.clone());
    unique
}

async fn call(tools: &Caller, name: &str, input: Value) -> Result<Result<Value, ToolError>, Error> {
    Ok(match tools.call(name, input).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error),
    })
}

async fn must(ctx: &Ctx, name: &str, input: Value) -> Result<Value, Error> {
    call(&ctx.tools(), name, input).await?.map_err(Error::from)
}

async fn form_for(ctx: &Ctx, name: &str, holders: &[String], submit_text: &str, publish: bool) -> Result<String, Error> {
    let has = |kind: &str| holders.iter().any(|h| h == kind);
    let contact = has("contact");
    let apply = has("sales");
    let mut fields = vec![json!({ "key": "name", "label": "Your name", "type": "text", "mapTo": "contact.name", "required": true }), json!({ "key": "email", "label": "Email", "type": "email", "mapTo": "contact.email", "required": true })];
    if contact || apply || has("booking") {
        fields.push(json!({ "key": "phone", "label": "Phone", "type": "phone", "mapTo": "contact.phone", "required": false }));
    }
    if contact {
        fields.push(json!({ "key": "message", "label": "How can we help?", "type": "text", "multiline": true, "mapTo": null, "required": true }));
    }
    if apply {
        fields.push(json!({ "key": "about", "label": "Tell us a little about yourself and what you want from this", "type": "text", "multiline": true, "mapTo": null, "required": false }));
    }
    let mut input = Map::new();
    input.insert("name".into(), json!(js::slice(name, 0, Some(255))));
    input.insert("fields".into(), Value::Array(fields));
    if !submit_text.is_empty() {
        input.insert("submitText".into(), json!(js::slice(submit_text, 0, Some(60))));
    }
    let made = must(ctx, "sites.forms.create", Value::Object(input)).await?;
    let id = made.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    if !publish {
        return Ok(id);
    }
    if let Err(error) = call(&ctx.tools(), "sites.forms.update", json!({ "id": id, "publish": true })).await?
        && error.code != ErrorCode::Forbidden
    {
        return Err(error.into());
    }
    Ok(id)
}

async fn request_host(ctx: &Ctx) -> Result<Option<String>, Error> {
    let row = one(db_of(ctx)?, "SELECT current_setting('mados.request_host', true) AS host", params![]).await?;
    Ok(row.and_then(|r| r.str("host")).filter(|h| !h.is_empty()))
}

#[derive(Clone, Debug)]
struct Bookable {
    id: String,
    name: String,
    minutes: f64,
    link: String,
    sends: Sends,
    price: Option<(f64, String)>,
}

fn channels(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|list| list.iter().map(|x| x.get("channel").and_then(Value::as_str).unwrap_or("").to_owned()).collect()).unwrap_or_default()
}

async fn bookable(tools: &Caller, host: Option<&str>) -> Result<Vec<Bookable>, Error> {
    let Ok(listed) = call(tools, "calendars.list", json!({})).await? else { return Ok(Vec::new()) };
    let calendars = listed.get("calendars").and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(calendars
        .iter()
        .filter_map(|c| {
            let raw = c.get("link").and_then(Value::as_str).unwrap_or("");
            let link = if raw.starts_with("http:") || raw.starts_with("https:") {
                Some(raw.to_owned())
            } else {
                host.map(|host| format!("https://{host}{raw}"))
            };
            let payment = c.get("payment").filter(|p| !p.is_null());
            let charged = [payment.and_then(|p| p.get("price")), payment.and_then(|p| p.get("deposit"))]
                .into_iter()
                .flatten()
                .find(|m| !m.is_null() && m.get("amountMicros").and_then(Value::as_f64).is_some_and(|n| n > 0.0))
                .map(|m| (m.get("amountMicros").and_then(Value::as_f64).unwrap_or(0.0), m.get("currency").and_then(Value::as_str).unwrap_or("").to_owned()));
            let link = link?;
            if !BOOK_LINK.is_match(raw) {
                return None;
            }
            Some(Bookable {
                id: c.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                name: c.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
                minutes: c.get("durationMinutes").and_then(Value::as_f64).unwrap_or(0.0),
                link,
                sends: Sends { confirm: channels(c.get("confirmations")), remind: channels(c.get("reminders")) },
                price: charged,
            })
        })
        .collect())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Planned {
    id: String,
    title: String,
    path: String,
    kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Tries {
    unit: String,
    count: i64,
    next: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Claim {
    token: String,
    until: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AskedBy {
    kind: String,
    id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunState {
    #[serde(rename = "type")]
    type_: String,
    prompt: String,
    count: i64,
    brand: Map<String, Value>,
    host: Option<String>,
    business: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calendar_id: Option<String>,
    calendar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sends: Option<Sends>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    minutes: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<Vec<String>>,
    plan: Option<Vec<Planned>>,
    drafts: Vec<Value>,
    reviewed: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    done: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attempt: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kept: Option<bool>,
    project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    finished: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked_by: Option<AskedBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    may_publish: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forms: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    form_words: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved: Option<Vec<Option<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<Vec<Option<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theirs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    images: Option<BTreeMap<String, BTreeMap<String, String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pictured: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    missed: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    missed_why: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answers: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    costs: BTreeMap<String, Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tries: Option<Tries>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed_page: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claim: Option<Claim>,
}

impl RunState {
    fn attempt_key(&self) -> String {
        self.attempt.map_or_else(|| "undefined".to_owned(), |attempt| attempt.to_string())
    }

    fn plan(&self) -> &[Planned] {
        self.plan.as_deref().unwrap_or(&[])
    }

    fn draft(&self, page: usize) -> Option<Drafted> {
        self.drafts.get(page).filter(|d| !d.is_null()).and_then(|d| serde_json::from_value(d.clone()).ok())
    }

    fn has_draft(&self, page: usize) -> bool {
        self.drafts.get(page).is_some_and(|d| !d.is_null())
    }

    fn set_draft(&mut self, page: usize, drafted: &Drafted) {
        while self.drafts.len() <= page {
            self.drafts.push(Value::Null);
        }
        self.drafts[page] = serde_json::to_value(drafted).unwrap_or(Value::Null);
    }

    fn reviewed(&self, page: usize) -> bool {
        self.reviewed.get(page) == Some(&Value::Bool(true))
    }

    fn set_reviewed(&mut self, page: usize) {
        while self.reviewed.len() <= page {
            self.reviewed.push(Value::Null);
        }
        self.reviewed[page] = Value::Bool(true);
    }

    fn theirs(&self) -> &[String] {
        self.theirs.as_deref().unwrap_or(&[])
    }

    fn pending_at(&self, page: usize) -> bool {
        self.pending.as_ref().and_then(|p| p.get(page)).is_some_and(Option::is_some)
    }

    fn title(&self, page: usize) -> String {
        self.plan().get(page).map_or_else(|| format!("page {}", page + 1), |p| p.title.clone())
    }

    fn business_or_prompt(&self) -> String {
        self.business.clone().unwrap_or_else(|| js::slice(&self.prompt, 0, Some(80)))
    }
}

fn run_of(state: &Value) -> Result<RunState, Error> {
    let mut state = state.clone();
    if state.get("pictured").and_then(Value::as_array).is_some_and(Vec::is_empty) {
        state["pictured"] = json!({});
    }
    serde_json::from_value(state).map_err(|error| Error::other(format!("a Sites generation's state does not read: {error}")))
}

fn studio_state(state: &Value) -> Result<StudioState, Error> {
    serde_json::from_value(state.clone()).map_err(|error| Error::other(format!("an AI studio run's state does not read: {error}")))
}

fn value_of<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

#[derive(Clone, Debug)]
struct Want {
    page: usize,
    index: usize,
    prompt: String,
    key: String,
}

#[derive(Clone, Debug)]
enum Unit {
    Outline,
    Draft(usize),
    Review(usize),
    Setup,
    Save(usize),
    Picture(Want),
    Wait(i64),
    Finish,
}

impl Unit {
    fn is_text(&self) -> bool {
        matches!(self, Unit::Outline | Unit::Draft(_) | Unit::Review(_))
    }

    fn key(&self) -> String {
        match self {
            Unit::Outline => "outline".to_owned(),
            Unit::Draft(page) => format!("draft-{page}"),
            Unit::Review(page) => format!("review-{page}"),
            _ => String::new(),
        }
    }
}

fn tries_of(state: &RunState, key: &str) -> i64 {
    state.tries.as_ref().filter(|t| t.unit == key).map_or(0, |t| t.count)
}

fn hash_of(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn with_at(list: Option<&Vec<Option<String>>>, size: usize, index: usize, value: Option<String>) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = (0..size).map(|i| list.and_then(|l| l.get(i)).cloned().flatten()).collect();
    while out.len() <= index {
        out.push(None);
    }
    out[index] = value;
    out
}

fn without_key(answers: Option<&BTreeMap<String, String>>, key: &str) -> BTreeMap<String, String> {
    answers.map(|a| a.iter().filter(|(k, _)| *k != key).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
}

fn listed(names: &[String]) -> String {
    if names.len() <= 1 {
        return names.join("");
    }
    format!("{} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1])
}

fn turn_of(id: &str, state: &RunState) -> Turn {
    Turn { id: format!("sites.generation:{id}:{}", state.attempt_key()), max_calls: 50.min(2 * state.count + 3), hold: Some(true) }
}

fn retried(error: &Error) -> bool {
    error.as_tool().is_some_and(|t| matches!(t.code, ErrorCode::Internal | ErrorCode::OperationInProgress))
}

fn not_made(error: &ToolError) -> &'static str {
    if matches!(error.code, ErrorCode::Internal | ErrorCode::OperationInProgress) {
        "the picture service was busy"
    } else if error.code == ErrorCode::QuotaExceeded {
        "the Wallet could not pay for them"
    } else if matches!(error.code, ErrorCode::Forbidden | ErrorCode::ApprovalRequired) {
        "AI pictures are not allowed here"
    } else {
        "the picture service turned them down"
    }
}

fn form_node(which: &str) -> Value {
    json!({ "type": "form", "props": { "formId": which } })
}

fn goal(href: &str, label: &str, holds: Option<Value>, place: &'static str) -> PageGoal {
    PageGoal { href: href.to_owned(), label: label.to_owned(), holds, place }
}

fn goal_of(state: &RunState, index: usize) -> PageGoal {
    let plan = state.plan();
    let Some(page) = plan.get(index) else { return goal("", "", None, "hero") };
    let funnel = state.type_ == "funnel";
    let next = if funnel { plan.get(index + 1) } else { None };
    if page.kind == "booking" {
        return match &state.calendar {
            Some(link) if !link.is_empty() => goal("#book", "Book now", Some(json!({ "type": "calendar", "props": { "link": link } })), "hero"),
            _ => goal("#signup", "Request a time", Some(form_node(SIGNUP_FORM)), "hero"),
        };
    }
    if funnel {
        if page.kind == "thank-you" {
            return if next.is_some() { goal("#next", "Continue", None, "hero") } else { goal("", "", None, "hero") };
        }
        if page.kind == "sales" {
            return match next {
                Some(n) if n.kind != "thank-you" => goal("#next", "Get started", None, "hero"),
                _ => goal("#signup", "Apply now", Some(form_node(SIGNUP_FORM)), "cta"),
            };
        }
        return goal("#signup", "Sign up", Some(form_node(SIGNUP_FORM)), "hero");
    }
    if page.kind == "contact" {
        return goal("#signup", "Send", Some(form_node(CONTACT_FORM)), "hero");
    }
    if page.kind == "thank-you" {
        return goal("/", "Back to the home page", None, "hero");
    }
    let towards = plan.iter().find(|p| p.kind == "booking").map(|p| p.path.clone()).or_else(|| plan.iter().find(|p| p.kind == "contact").map(|p| p.path.clone()));
    if let Some(towards) = towards
        && towards != page.path
    {
        return goal(&towards, "Get in touch", None, "hero");
    }
    goal("#signup", "Get in touch", Some(form_node(CONTACT_FORM)), "cta")
}

fn all_reviewed(state: &RunState) -> bool {
    state.plan.as_ref().is_some_and(|plan| (0..plan.len()).all(|page| state.reviewed(page)))
}

fn picture_wants(state: &RunState) -> Vec<Want> {
    let plan = state.plan();
    let theirs: BTreeSet<&String> = state.theirs().iter().collect();
    let mut wants = Vec::new();
    for page in 0..state.drafts.len() {
        let Some(drafted) = state.draft(page) else { continue };
        let Some(id) = plan.get(page).map(|p| &p.id) else { continue };
        if theirs.contains(id) {
            continue;
        }
        let aim = goal_of(state, page);
        for ImageWant { index, prompt } in image_wants(&shaped(&drafted, &aim), &aim) {
            wants.push(Want { page, index, prompt, key: format!("{id}:{index}") });
        }
    }
    wants.truncate(MOST_IMAGES);
    wants
}

fn pictured(state: &RunState, key: &str) -> bool {
    state.pictured.as_ref().is_some_and(|p| p.contains_key(key))
}

fn parse_ms(text: &str) -> f64 {
    date_parse(text).map_or(f64::NAN, |ms| ms as f64)
}

fn next_unit(state: &RunState, now: i64) -> Unit {
    let Some(plan) = &state.plan else { return Unit::Outline };
    if state.project_id.is_none() {
        return Unit::Setup;
    }
    let pending: &[Option<String>] = state.pending.as_deref().unwrap_or(&[]);
    if let Some(due) = pending.iter().position(|until| until.as_deref().is_some_and(|u| parse_ms(u) <= now as f64)) {
        return Unit::Save(due);
    }
    for page in 0..plan.len() {
        if !state.has_draft(page) {
            return Unit::Draft(page);
        }
        if !state.reviewed(page) {
            return Unit::Review(page);
        }
    }
    if let Some(want) = picture_wants(state).into_iter().find(|w| !pictured(state, &w.key)) {
        return Unit::Picture(want);
    }
    let mut soonest: Option<f64> = None;
    for at in pending.iter().flatten() {
        let ms = parse_ms(at);
        if soonest.is_none_or(|s| ms < s) {
            soonest = Some(ms);
        }
    }
    if let Some(until) = soonest {
        return Unit::Wait(until as i64);
    }
    Unit::Finish
}

fn text_unit_of(state: &RunState) -> Option<Unit> {
    let Some(plan) = &state.plan else { return Some(Unit::Outline) };
    for page in 0..plan.len() {
        if !state.has_draft(page) {
            return Some(Unit::Draft(page));
        }
        if !state.reviewed(page) {
            return Some(Unit::Review(page));
        }
    }
    None
}

struct Progress {
    done: i64,
    total: i64,
    doing: String,
    pages: Vec<Value>,
}

fn progress_of(state: &RunState, status: &str, now: Option<i64>) -> Progress {
    let plan = state.plan();
    let wants = if all_reviewed(state) { picture_wants(state) } else { Vec::new() };
    let settled = wants.iter().filter(|w| pictured(state, &w.key)).count() as i64;
    let total = 3 + 2 * state.plan.as_ref().map_or(state.count, |p| p.len() as i64) + wants.len() as i64;
    let counted = i64::from(state.plan.is_some())
        + i64::from(state.project_id.as_deref().is_some_and(|p| !p.is_empty()))
        + state.drafts.iter().filter(|d| !d.is_null()).count() as i64
        + state.reviewed.iter().filter(|r| truthy(r)).count() as i64
        + settled
        + i64::from(state.finished == Some(true));
    let unit = if status == "running" && state.finished != Some(true) { Some(next_unit(state, 0)) } else { None };
    let waiting_on = state.pending.as_ref().and_then(|p| p.iter().position(Option::is_some)).map_or(-1, |i| i as i64);
    let title_at = |page: i64| if page < 0 { format!("page {}", page + 1) } else { state.title(page as usize) };
    let mut doing = match &unit {
        None => "Done".to_owned(),
        Some(Unit::Outline) => "Planning the pages".to_owned(),
        Some(Unit::Setup) => "Setting up the Site".to_owned(),
        Some(Unit::Draft(page)) => format!("Writing {}", state.title(*page)),
        Some(Unit::Review(page)) => format!("Reviewing {}", state.title(*page)),
        Some(Unit::Picture(_)) => format!("Making the pictures ({} of {})", settled + 1, wants.len()),
        Some(Unit::Wait(_) | Unit::Save(_)) => format!("Waiting to save {}: someone is editing it", title_at(waiting_on)),
        Some(Unit::Finish) => "Putting the finishing touches".to_owned(),
    };
    if let Some(unit) = &unit {
        let trying = match unit {
            u if u.is_text() => state.tries.as_ref().is_some_and(|t| t.unit == u.key()),
            Unit::Picture(want) => state.tries.as_ref().is_some_and(|t| t.unit == format!("picture-{}", want.key)),
            _ => false,
        };
        if trying {
            doing = format!("{doing} (trying again shortly)");
        }
        if let (Some(now), Some(claim)) = (now, &state.claim)
            && parse_ms(&claim.until) < now as f64
        {
            doing = "Resuming…".to_owned();
        }
    }
    let page_state = |page: usize| -> &'static str {
        if status == "failed" && state.failed_page == Some(page as i64) {
            return "failed";
        }
        if state.reviewed(page) {
            return if state.pending_at(page) { "reviewing" } else { "done" };
        }
        let current = matches!(&unit, Some(Unit::Draft(p) | Unit::Review(p)) if *p == page);
        if state.has_draft(page) {
            return if current { "reviewing" } else { "written" };
        }
        if current { "writing" } else { "waiting" }
    };
    let pages = plan.iter().enumerate().map(|(page, p)| json!({ "id": p.id, "title": p.title, "path": p.path, "state": page_state(page) })).collect();
    Progress { done: if status == "done" { total } else { counted.min(total) }, total, doing, pages }
}

fn with_forms(nodes: Vec<Value>, forms: &BTreeMap<String, String>) -> Vec<Value> {
    nodes
        .into_iter()
        .map(|node| {
            let Value::Object(mut node) = node else { return node };
            let pending = if node.get("type").and_then(Value::as_str) == Some("form") {
                node.get("props").and_then(|p| p.get("formId")).and_then(Value::as_str).and_then(|id| forms.get(id)).cloned()
            } else {
                None
            };
            if let Some(form_id) = pending
                && let Some(Value::Object(props)) = node.get_mut("props")
            {
                props.insert("formId".into(), json!(form_id));
            }
            if let Some(Value::Array(children)) = node.get("children").cloned()
                && !children.is_empty()
            {
                node.insert("children".into(), Value::Array(with_forms(children, forms)));
            }
            Value::Object(node)
        })
        .collect()
}

fn page_text(lib: &Library, state: &RunState, index: usize, year: &str) -> Result<String, Error> {
    let plan = state.plan();
    let Some(page) = plan.get(index) else { return Err(Error::other(format!("a drafted project has no page {index}"))) };
    let business = state.business_or_prompt();
    let funnel = state.type_ == "funnel";
    let aim = goal_of(state, index);
    let logo = state.brand.get("logo").filter(|l| truthy(l)).cloned();
    let links: Vec<Value> = if funnel { Vec::new() } else { plan.iter().filter(|p| p.path != "/").take(5).map(|p| json!({ "label": p.title, "href": p.path })).collect() };
    let mut header_props = Map::new();
    header_props.insert("name".into(), json!(business));
    if let Some(logo) = logo {
        header_props.insert("logo".into(), logo);
    }
    header_props.insert("links".into(), Value::Array(links.clone()));
    if !(funnel || aim.href.is_empty() || aim.href.starts_with('#')) {
        header_props.insert("buttonText".into(), json!(aim.label));
        header_props.insert("buttonHref".into(), json!(aim.href));
    }
    let header = json!({ "type": "header", "props": header_props });
    let footer = json!({ "type": "footer", "props": { "name": business, "links": links, "note": format!("© {year} {business}") } });
    let Some(drafted) = state.draft(index) else {
        let hero = json!({ "type": "hero", "props": { "headline": page.title, "subheadline": "This page is being written with AI. It fills in here on its own in a minute or two.", "layout": "centered" } });
        return Ok(write_json(&json!({ "format": 1, "kind": "web", "seo": { "title": page.title }, "body": [header, hero, footer] })));
    };
    let forms = state.forms.clone().unwrap_or_default();
    let images: BTreeMap<usize, String> = state.images.as_ref().and_then(|i| i.get(&page.id)).map(|own| own.iter().filter_map(|(at, url)| at.parse::<usize>().ok().map(|at| (at, url.clone()))).collect()).unwrap_or_default();
    let mut body = with_forms(page_nodes(lib, &shaped(&drafted, &aim), &aim, &images, header, footer), &forms);
    if state.type_ == "blog" && page.path == "/" {
        let posts = json!({ "type": "section", "children": [{ "type": "posts", "props": { "limit": 10 } }] });
        let at = body.len().min(2);
        body.insert(at, posts);
    }
    let mut seo = Map::new();
    seo.insert("title".into(), json!(if drafted.title.is_empty() { page.title.clone() } else { drafted.title.clone() }));
    if !drafted.description.is_empty() {
        seo.insert("description".into(), json!(drafted.description));
    }
    Ok(write_json(&json!({ "format": 1, "kind": "web", "seo": seo, "body": body })))
}

fn length_of(state: &RunState, drafted: Drafted) -> Drafted {
    match (minutes_said(&state.prompt), state.minutes) {
        (Some(said), Some(minutes)) => with_length(&drafted, said, minutes as i64),
        _ => drafted,
    }
}

struct TextAsk {
    brief: String,
    schema: Value,
    thinking: Option<&'static str>,
    calendars: Vec<Bookable>,
    asked: Option<Bookable>,
}

fn short(words: &str) -> String {
    if js::len16(words) <= 48 {
        return words.to_owned();
    }
    let cut = js::slice(words, 0, Some(48));
    TAIL_WORD.replace(&cut, "").into_owned()
}

fn plain(words: &Value) -> String {
    match words.as_str() {
        Some(text) => short(&js::trim(&CONTROLS.replace_all(&SPACES.replace_all(text, " "), ""))),
        None => String::new(),
    }
}

async fn text_ask(lib: &Library, tools: &Caller, state: &RunState, unit: &Unit) -> Result<Option<TextAsk>, Error> {
    if let Unit::Outline = unit {
        let calendars = bookable(tools, state.host.as_deref()).await?;
        let asked = calendars.iter().find(|c| Some(&c.id) == state.calendar_id.as_ref()).cloned();
        let names: Vec<String> = if asked.is_some() { Vec::new() } else { calendars.iter().map(|c| c.name.clone()).collect() };
        let mut lines = vec![
            format!(
                "Plan a {}-page {} for this business. Answer with JSON alone, no code fences: {{ \"name\": \"...\", \"business\": \"...\", \"pages\": [{{ \"path\": \"/\", \"title\": \"...\", \"kind\": \"...\" }}, ...] }}, exactly {} pages, the first at \"/\", each path lower-case words joined by hyphens.",
                state.count, state.type_, state.count
            ),
            format!("name: what this {} is, in 2 to 6 plain words ending with \"{}\" (\"Whitening consultation funnel\", \"Family dental website\"), as its list of projects shows it; not the business's name alone.", state.type_, state.type_),
            "business: the business's own name as the description gives it; else 2 to 4 plain words naming what it is (\"Career coaching\", \"Bookkeeping workshop\"). Never an invented brand name, never the description itself.".to_owned(),
        ];
        if names.len() > 1 && asked.is_none() {
            let shown: Vec<String> = calendars
                .iter()
                .map(|c| format!("{} ({} min, {})", js::json_string(&c.name), js::number_string(c.minutes), c.price.as_ref().map_or_else(|| "free".to_owned(), |(micros, currency)| price_text(*micros, currency))))
                .collect();
            lines.push(format!("calendar: the Calendar a booking page frames, the one whose name, length and price best fit what the description books (a free offer takes a free Calendar): {}.", shown.join(", ")));
        }
        lines.push(outline_for(&state.type_, state.count));
        lines.push(String::new());
        lines.push(state.prompt.clone());
        return Ok(Some(TextAsk { brief: lines.join("\n"), schema: outline_schema(state.count, &names), thinking: Some("low"), calendars, asked }));
    }
    let plan = state.plan();
    let (Unit::Draft(index) | Unit::Review(index)) = unit else { return Ok(None) };
    let Some(page) = plan.get(*index) else { return Ok(None) };
    if let Unit::Draft(_) = unit {
        let pages: Vec<BriefPage> = plan.iter().map(|p| BriefPage { title: &p.title, path: &p.path, kind: &p.kind }).collect();
        let aim = goal_of(state, *index);
        let business = state.business.clone().unwrap_or_default();
        let brief = page_brief(&PageBrief { kind_of_site: &state.type_, kind: &page.kind, title: &page.title, path: &page.path, prompt: &state.prompt, business: &business, goal: &aim, pages, minutes: state.minutes.map(|m| m as i64) });
        return Ok(Some(TextAsk { brief, schema: sections_schema(lib), thinking: None, calendars: Vec::new(), asked: None }));
    }
    let Some(draft) = state.draft(*index) else { return Ok(None) };
    let allowed = state.sends.clone().unwrap_or_else(sends_nothing);
    let mut gaps = gaps_of(&draft);
    gaps.extend(promises_in(&draft, &allowed).iter().map(|t| format!("it promises a message nothing sends (\"{}\"): take it out", js::slice(t, 0, Some(160)))));
    let raw = state.drafts.get(*index).cloned().unwrap_or(Value::Null);
    Ok(Some(TextAsk { brief: review_brief(&page.kind, &state.prompt, &raw, &gaps, state.minutes.map(|m| m as i64)), schema: sections_schema(lib), thinking: None, calendars: Vec::new(), asked: None }))
}

fn apply_text(state: &mut RunState, unit: &Unit, ask: &TextAsk, answer: &Value) -> Result<(), Error> {
    match unit {
        Unit::Outline => {
            let listed_pages: Vec<Value> = answer.get("pages").and_then(Value::as_array).map(|p| p.iter().take(state.count.max(0) as usize).cloned().collect()).unwrap_or_default();
            if listed_pages.is_empty() {
                return Err(ToolError::internal("The generation failed: the AI answered no pages.").into());
            }
            let business = plain(answer.get("business").unwrap_or(&Value::Null));
            state.business = Some(if business.is_empty() { plain(&json!(state.prompt)) } else { business });
            let named = plain(answer.get("name").unwrap_or(&Value::Null));
            state.name = if named.is_empty() { None } else { Some(named) };
            let mut taken = BTreeSet::new();
            let plan: Vec<Planned> = listed_pages
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let title = p.get("title").and_then(Value::as_str).map(js::trim).filter(|t| !t.is_empty()).map_or_else(|| format!("Page {}", i + 1), |t| js::slice(&t, 0, Some(120)));
                    Planned { id: new_id(), title, path: address_from(p.get("path").unwrap_or(&Value::Null), i, &mut taken), kind: kind_of(p.get("kind").unwrap_or(&Value::Null), i, &state.type_) }
                })
                .collect();
            state.drafts = plan.iter().map(|_| Value::Null).collect();
            state.reviewed = plan.iter().map(|_| Value::Bool(false)).collect();
            let booking = plan.iter().any(|p| p.kind == "booking");
            let mut said = vec![state.prompt.clone()];
            said.extend(plan.iter().map(|p| p.title.clone()));
            let words = said.join(" ");
            state.plan = Some(plan);
            let is_free = free(&words);
            let pool: Vec<Bookable> = if is_free && ask.calendars.iter().any(|c| c.price.is_none()) { ask.calendars.iter().filter(|c| c.price.is_none()).cloned().collect() } else { ask.calendars.clone() };
            let chosen: Option<Bookable> = if !booking {
                None
            } else {
                ask.asked
                    .clone()
                    .or_else(|| pool.iter().find(|c| Some(c.name.as_str()) == answer.get("calendar").and_then(Value::as_str)).cloned())
                    .or_else(|| if pool.len() == 1 { pool.first().cloned() } else { calendar_by_words(&pool, |c| c.name.as_str(), &words).cloned() })
            };
            state.calendar = chosen.as_ref().map(|c| c.link.clone());
            state.sends = Some(chosen.as_ref().map_or_else(sends_nothing, |c| c.sends.clone()));
            state.minutes = chosen.as_ref().map(|c| c.minutes);
            let length = minutes_said(&state.prompt);
            let mut notes = Vec::new();
            if booking && chosen.is_none() && ask.calendars.len() > 1 {
                notes.push("Several Calendars could fit, so the booking page asks for a time with a form. Put the Calendar it should show in its hero in the editor.".to_owned());
            }
            if let Some(c) = &chosen {
                if is_free && let Some((micros, currency)) = &c.price {
                    notes.push(format!("The pages offer it free, but the Calendar \"{}\" charges {} to book. Pick a free Calendar in the booking page's hero in the editor, or take the charge off the Calendar.", c.name, price_text(*micros, currency)));
                }
                if let Some(length) = length
                    && length as f64 != c.minutes
                {
                    let minutes = js::number_string(c.minutes);
                    notes.push(format!("The description says {length} minutes, but the Calendar \"{}\" books {minutes}-minute visits, so the pages say {minutes} minutes. Change the Calendar's length in its settings if {length} minutes is right, then the pages' words.", c.name));
                }
                if !c.sends.confirm.iter().any(|x| x == "email") {
                    notes.push(format!("The Calendar \"{}\" sends no confirmation email, so the pages promise none. Turn one on in its settings to send one.", c.name));
                }
            }
            state.notes = Some(notes);
            Ok(())
        }
        Unit::Draft(index) => {
            let title = state.title(*index);
            let Some(drafted) = drafted_of(answer) else { return Err(ToolError::internal(format!("The generation failed: the AI answered {title} with no sections.")).into()) };
            let drafted = length_of(state, drafted);
            state.set_draft(*index, &drafted);
            Ok(())
        }
        Unit::Review(index) => {
            let Some(draft) = state.draft(*index) else { return Ok(()) };
            let allowed = state.sends.clone().unwrap_or_else(sends_nothing);
            let reviewed = without_promises(&drafted_of(answer).unwrap_or(draft), &allowed);
            let reviewed = length_of(state, reviewed);
            state.set_draft(*index, &reviewed);
            state.set_reviewed(*index);
            Ok(())
        }
        _ => Ok(()),
    }
}

fn stopped_by(error: &Error, state: &RunState, unit: &Unit, tries: i64) -> String {
    let at = match unit {
        Unit::Outline => "planning the pages".to_owned(),
        Unit::Setup => "setting up the Site".to_owned(),
        Unit::Draft(page) => format!("writing {}", state.title(*page)),
        Unit::Review(page) => format!("reviewing {}", state.title(*page)),
        Unit::Save(page) => format!("saving {}", state.title(*page)),
        Unit::Picture(_) => "making the pictures".to_owned(),
        _ => "finishing".to_owned(),
    };
    let body = error.as_tool();
    let said = body.map_or_else(String::new, |b| js::trim(&SENTENCE.find_iter(&b.message).map(|m| m.as_str()).filter(|s| !NOTHING_SAID.is_match(s)).collect::<String>()).to_owned());
    let why = if unit.is_text() && retried(error) && tries > 0 {
        format!("the AI service could not answer after {tries} {}.", if tries == 1 { "try" } else { "tries" })
    } else if body.is_some_and(|b| b.code == ErrorCode::NotFound) && state.project_id.is_some() {
        "the Site was deleted, so there was nowhere to save the pages.".to_owned()
    } else if !said.is_empty() {
        LAST_STOP.replace(&said, ".").into_owned()
    } else {
        "something went wrong on our side.".to_owned()
    };
    let made: Vec<String> = state.plan().iter().enumerate().filter(|(page, _)| state.has_draft(*page) && !state.pending_at(*page)).map(|(_, p)| p.title.clone()).collect();
    let charged = if state.kept == Some(true) { " and charged" } else { "" };
    let kept_words = if !made.is_empty() {
        format!("{} {} written, saved and charged. Choose Retry to finish the rest.", listed(&made), if made.len() == 1 { "is" } else { "are" })
    } else if state.plan.is_none() {
        "Nothing was made or charged. Choose Retry to start again.".to_owned()
    } else if state.project_id.is_none() {
        format!("The page plan is kept{charged}. Choose Retry to continue.")
    } else {
        format!("The Site and its pages are set up{}. Choose Retry to write the pages.", if state.kept == Some(true) { ", and its plan is charged" } else { "" })
    };
    let logged = body.map_or_else(|| json!(error.to_string()), value_of);
    eprintln!("{}", json!({ "message": "sites.generation stopped", "unit": unit_name(unit), "tries": tries, "error": logged }));
    js::slice(&format!("It stopped {at}: {why} {kept_words}"), 0, Some(2000))
}

fn unit_name(unit: &Unit) -> &'static str {
    match unit {
        Unit::Outline => "outline",
        Unit::Draft(_) => "draft",
        Unit::Review(_) => "review",
        Unit::Setup => "setup",
        Unit::Save(_) => "save",
        Unit::Picture(_) => "picture",
        Unit::Wait(_) => "wait",
        Unit::Finish => "finish",
    }
}

#[derive(Clone, Debug)]
pub struct GenerationRow {
    pub id: String,
    pub status: String,
    pub name: String,
    pub state: Value,
    pub user_id: Option<String>,
    pub project_id: Option<String>,
    pub error: Option<String>,
    pub version: i64,
    pub created_at: String,
    pub updated_at: String,
}

const GENERATION: &str = "SELECT id, status, name, state, user_id, project_id, error, version::text AS version, created_at, updated_at FROM sites_generations";
const RETURNING: &str = "RETURNING id, status, name, state, user_id, project_id, error, version::text AS version, created_at, updated_at";

fn generation_row(row: &Row) -> GenerationRow {
    GenerationRow {
        id: row.string("id"),
        status: row.string("status"),
        name: row.string("name"),
        state: row.value("state"),
        user_id: row.str("user_id"),
        project_id: row.str("project_id"),
        error: row.str("error"),
        version: row.i64("version").unwrap_or(0),
        created_at: row.string("created_at"),
        updated_at: row.string("updated_at"),
    }
}

fn opt(value: Option<&str>) -> Param {
    value.map_or(Param::Null, Param::from)
}

pub fn generation_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("status", z::enumeration(&["running", "done", "failed", "discarded"])),
        ("name", z::string()),
        ("type", z::enumeration(&GENERATED_TYPES)),
        ("done", z::number().int()),
        ("total", z::number().int()),
        ("doing", z::string()),
        ("cost", money().optional()),
        ("error", z::string().nullable()),
        ("resultPage", z::string().optional()),
        ("notes", z::array(z::string())),
        ("projectId", ID.clone().nullable()),
        ("pages", z::array(z::object([("id", ID.clone()), ("title", z::string()), ("path", z::string()), ("state", z::enumeration(&PAGE_STATES))]))),
        ("createdAt", instant()),
        ("updatedAt", instant()),
    ])
}

fn plain_note(note: &str) -> String {
    match PICTURES_NOTE.captures(note) {
        Some(c) => format!("Pictures couldn't be made just now ({} of {}); add one in the editor or retry.", &c[1], &c[2]),
        None => note.to_owned(),
    }
}

pub fn generation_out(row: &GenerationRow, now: Option<i64>) -> Result<Value, Error> {
    let mut out = Map::new();
    out.insert("id".into(), json!(row.id));
    out.insert("status".into(), json!(row.status));
    out.insert("name".into(), json!(row.name));
    out.insert("type".into(), row.state.get("type").cloned().unwrap_or(Value::Null));
    if let Some(page) = row.state.get("resultPage") { out.insert("resultPage".into(), page.clone()); }
    let studio = is_studio(&row.state);
    let notes: Vec<String>;
    if studio {
        let progress = studio_progress(&studio_state(&row.state)?);
        out.insert("done".into(), json!(progress.done));
        out.insert("total".into(), json!(progress.total));
        out.insert("doing".into(), json!(progress.doing));
        out.insert("since".into(), json!(progress.since));
        out.insert("pages".into(), json!([]));
        notes = Vec::new();
    } else {
        let state = run_of(&row.state)?;
        let progress = progress_of(&state, &row.status, now);
        let mut costs = state.costs.values();
        if let Some(first) = costs.next() {
            let total = costs.try_fold(first.amount_micros, |sum, cost| {
                if cost.currency != first.currency { return None; }
                sum.checked_add(cost.amount_micros)
            });
            if let Some(amount) = total {
                out.insert("cost".into(), json!({"amountMicros":amount,"currency":first.currency}));
            }
        }
        out.insert("done".into(), json!(progress.done));
        out.insert("total".into(), json!(progress.total));
        out.insert("doing".into(), json!(progress.doing));
        out.insert("pages".into(), Value::Array(progress.pages));
        notes = state.notes.unwrap_or_default().iter().map(|n| plain_note(n)).collect();
    }
    let doing = match row.status.as_str() {
        "running" => out.get("doing").cloned().unwrap_or(Value::Null),
        "done" => json!("Done"),
        "failed" => json!("Stopped"),
        _ => json!("Discarded"),
    };
    out.insert("doing".into(), doing);
    out.insert("error".into(), json!(row.error));
    out.insert("notes".into(), json!(notes));
    out.insert("projectId".into(), json!(row.project_id));
    out.insert("createdAt".into(), json!(row.created_at));
    out.insert("updatedAt".into(), json!(row.updated_at));
    Ok(Value::Object(out))
}

fn logged_of(row: &GenerationRow) -> Value {
    json!({ "status": row.status, "name": row.name, "projectId": row.project_id, "error": row.error })
}

pub async fn require_generation(db: &Db, place: &Place, id: &str, lock: bool) -> Result<GenerationRow, Error> {
    let sql = format!("{GENERATION} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3{}", if lock { " FOR UPDATE" } else { "" });
    match one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await? {
        Some(row) => Ok(generation_row(&row)),
        None => Err(not_found().into()),
    }
}

async fn queue_on(db: &Db, id: &str) -> Result<(), Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('sites.generation:' || $1, 0))", params![id]).await?;
    Ok(())
}

fn collapse(text: &str) -> String {
    js::slice(&js::trim(&SPACES.replace_all(text, " ")), 0, Some(200))
}

pub async fn start_studio_run(ctx: &Ctx, place: &Place, state: &StudioState) -> Result<GenerationRow, Error> {
    let db = db_of(ctx)?;
    let id = new_id();
    let sql = format!("INSERT INTO sites_generations (sub_account_id, account_id, id, status, name, state, user_id, project_id, created_at, updated_at) VALUES ($1, $2, $3, 'running', $4, $5, $6, $7, $8, $8) {RETURNING}");
    let user = acting_user(&ctx.tenant);
    let made = one(db, &sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id.as_str()), Param::from(collapse(&state.request)), Param::json(&value_of(state)), opt(user.as_deref()), Param::from(state.project_id.as_str()), Param::from(now_iso(ctx))])
        .await?
        .ok_or_else(|| Error::other("a new studio run came back empty"))?;
    let made = generation_row(&made);
    changed(ctx, GENERATION_KIND, &id, None, (&logged_of(&made), 1));
    plan_step(db, &id, ctx.now(), ctx.now()).await?;
    Ok(made)
}

pub async fn end_studio_run(ctx: &Ctx, place: &Place, before: &GenerationRow, state: &StudioState) -> Result<GenerationRow, Error> {
    let sql = format!("UPDATE sites_generations SET status = 'done', state = $4, error = NULL, updated_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {RETURNING}");
    let row = one(db_of(ctx)?, &sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(before.id.as_str()), Param::json(&value_of(state)), Param::from(now_iso(ctx))])
        .await?
        .ok_or_else(|| Error::other("a studio run being ended came back empty"))?;
    Ok(generation_row(&row))
}

async fn plan_step(db: &Db, id: &str, now: i64, at: i64) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("generationId".into(), json!(id));
    schedule_event(
        db,
        &ScheduledEventInput { record_kind: Some(GENERATION_KIND.to_owned()), record_id: Some(id.to_owned()), data: Some(data), now: Some(now), tool: Some(STEP_TOOL.to_owned()), ..ScheduledEventInput::new(step_key(id), STEP_DUE, at.max(now)) },
    )
    .await
}

pub struct GenerationTarget(pub Platform);

async fn locked(db: &Db, place: &Place, id: &str) -> Result<Option<GenerationRow>, Error> {
    let sql = format!("{GENERATION} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE");
    Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await?.as_ref().map(generation_row))
}

async fn bump(db: &Db, place: &Place, id: &str, state: &StudioState) -> Result<i64, Error> {
    let row = one(db, "UPDATE sites_generations SET state = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version", &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id), Param::json(&value_of(state))]).await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

#[async_trait]
impl RecordUndoTarget for GenerationTarget {
    fn includes(&self) -> Vec<String> {
        vec![SETTLE.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        queue_on(db, record_id).await?;
        Ok(locked(db, place, record_id).await?.map(|row| row.version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let row = locked(db, place, record_id).await?;
        let run = match &row {
            Some(row) if is_studio(&row.state) => Some(studio_state(&row.state)?),
            _ => None,
        };
        if let Some(run) = &run
            && run.undone == Some(true)
        {
            return Ok(Restored { version: bump(db, place, record_id, run).await?, ..Restored::default() });
        }
        if !state.is_null() {
            return Err(ToolError::invalid("This AI ask was undone and cannot be brought back: ask again.").into());
        }
        let Some(row) = row else { return Err(Error::other(format!("AI run {record_id} is gone"))) };
        if let Some(run) = &run
            && row.status == "done"
            && let Some(saved) = run.saved_version.as_ref().and_then(Value::as_f64)
            && let Some(result) = &run.result
        {
            let at = iso_ms(self.0.now());
            let Some(project) = load_project(db, place, &run.project_id, &at, LoadOptions { lock: true, trash: true }).await? else {
                return Err(ToolError::invalid("The Site this AI ask changed is gone, so nothing was undone.").into());
            };
            if project.draft_version as f64 != saved {
                let newer = one(db, "SELECT note FROM sites_versions WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND version = $4", params![&place.sub_account_id, &place.account_id, &project.id, project.draft_version]).await?;
                let note = newer.and_then(|r| r.str("note")).unwrap_or_default();
                let what = if note.is_empty() { String::new() } else { format!(" (\"{}\")", js::slice(&note, 0, Some(80))) };
                return Err(ToolError::invalid(format!(
                    "The Site changed after this AI ask saved version {}: its draft is now version {}{what}, so nothing was undone. To go back to before the ask, restore version {} in Version history.",
                    js::number_string(saved),
                    project.draft_version,
                    result.before
                ))
                .into());
            }
            let was = draft_of(&state_of(&project));
            let mut back = was.clone();
            back["draftVersion"] = json!(result.before);
            let put = ProjectTarget(self.0.clone()).restore(db, place, &project.id, &back, None, None).await?;
            let mut undone = run.clone();
            undone.undone = Some(true);
            let version = bump(db, place, record_id, &undone).await?;
            let line = ChangeLine::new(PROJECT_KIND, project.id.clone(), Some(json_object(&was)), Some(json_object(&back)), Some(project.row_version), put.version);
            return Ok(Restored { version, also_changed: Some(vec![line]), put: None });
        }
        let gone = one(db, "DELETE FROM sites_generations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        let Some(gone) = gone else { return Err(Error::other(format!("AI run {record_id} is gone"))) };
        cancel_events(db, &step_key(record_id)).await?;
        Ok(Restored { version: gone.i64("version").unwrap_or(0) + 1, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let row = one(db, "SELECT status FROM sites_generations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        let status = row.and_then(|r| r.str("status")).unwrap_or_default();
        Ok(Some(if status == "failed" || status == "discarded" { "the AI ask has ended without changing the Site, so there is nothing to undo".to_owned() } else { String::new() }))
    }

    async fn after_undo(&self, ctx: &Ctx, _place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        for item in items {
            ctx.tools().call(SETTLE, json!({ "turnId": studio_turn(&item.record_id), "charge": false })).await?;
        }
        Ok(())
    }
}

pub fn generation_undo_targets(platform: &Platform) -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(GENERATION_KIND, Arc::new(GenerationTarget(platform.clone())))]
}

fn step_out(generation: Option<Value>, skipped: Option<&str>) -> Value {
    json!({ "generation": generation, "skipped": skipped })
}

fn idle(ctx: &Ctx, skipped: &str) -> Value {
    let out = step_out(None, Some(skipped));
    if ctx.activity.recorded() { out } else { kept(ctx, out) }
}

async fn save(ctx: &Ctx, place: &Place, before: &GenerationRow, status: &str, state: &Value, error: Option<&str>) -> Result<GenerationRow, Error> {
    let sql = format!(
        "UPDATE sites_generations SET status = $4, state = $5, error = $6, project_id = $7, name = $8, version = version + 1, updated_at = $9
        WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {RETURNING}"
    );
    let named = if is_studio(state) { None } else { state.get("name").filter(|n| !n.is_null()).or_else(|| state.get("business").filter(|b| !b.is_null())).and_then(Value::as_str).map(str::to_owned) };
    let name = js::slice(&named.unwrap_or_else(|| before.name.clone()), 0, Some(200));
    let project_id = state.get("projectId").and_then(Value::as_str);
    let row = one(
        db_of(ctx)?,
        &sql,
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(before.id.as_str()), Param::from(status), Param::json(state), opt(error), opt(project_id), Param::from(name), Param::from(now_iso(ctx))],
    )
    .await?
    .ok_or_else(|| Error::other("a generation being saved came back empty"))?;
    let row = generation_row(&row);
    if !same_value(&logged_of(before), &logged_of(&row)) {
        changed(ctx, GENERATION_KIND, &row.id, Some((&logged_of(before), before.version)), (&logged_of(&row), row.version));
    }
    Ok(row)
}

async fn settle_turn(ctx: &Ctx, turn: &str, charge: bool) -> Result<(), Error> {
    call(&ctx.tools(), SETTLE, json!({ "turnId": turn, "charge": charge })).await?.map_err(Error::from)?;
    Ok(())
}

async fn drop_run(ctx: &Ctx, id: &str, state: &RunState) -> Result<(), Error> {
    settle_turn(ctx, &turn_of(id, state).id, false).await
}

async fn settle_try(ctx: &Ctx, id: &str, state: &RunState) -> Result<(), Error> {
    settle_turn(ctx, &turn_of(id, state).id, state.kept == Some(true)).await
}

async fn result_state(ctx: &Ctx, place: &Place, id: &str, state: &RunState) -> Result<Value, Error> {
    let mut result = value_of(state);
    let sub = &place.sub_account_id;
    let mut page = format!("/s/{sub}/sites?run={id}");
    if let Some(site) = &state.project_id
        && !matches!(state.type_.as_str(), "website" | "funnel")
    {
        page = format!("/s/{sub}/sites/{site}");
    } else if let Some(site) = &state.project_id
        && let Some(project) = load_project(db_of(ctx)?, place, site, &now_iso(ctx), LoadOptions { lock: true, ..LoadOptions::default() }).await?
        && let Some(target) = state.plan().get(state.failed_page.unwrap_or_default() as usize)
    {
        page = format!("/s/{sub}/sites/{site}/editor?page={}&version={}&run={id}", target.id, project.draft_version);
    }
    result["resultPage"] = json!(page);
    Ok(result)
}

async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = input["userId"].as_str().unwrap_or_default();
    let principal = Principal { kind: PrincipalKind::User, id: user.to_owned(), on_behalf_of: None };
    let hidden = json!({"seen":false,"title":"","rows":[],"page":null});
    let Some(reader) = madops_base::kit::reader_as(&ctx, principal, "sites.generations.get").await? else { return Ok(hidden) };
    if !reader.services.may_do(MODULE, RoleAction::View).await? {
        return Ok(hidden);
    }
    let row = require_generation(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or_default(), false).await?;
    if row.user_id.as_deref() != Some(user) || is_studio(&row.state) {
        return Ok(hidden);
    }
    Ok(json!({"seen":true, "title":input["title"], "rows":[], "page":row.state.get("resultPage")}))
}

fn tell(ctx: &Ctx, row: &GenerationRow) {
    if row.status != "done" && row.status != "failed" {
        return;
    }
    let done = row.status == "done";
    let mut data = Map::new();
    data.insert("generationId".into(), json!(row.id));
    data.insert("projectId".into(), json!(row.project_id));
    if let Some(user) = &row.user_id {
        let notes: Vec<_> = row.state.get("notes").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(plain_note).collect();
        let (title, body) = if !done {
            (format!("Drafting \"{}\" stopped", row.name), row.error.clone().unwrap_or_else(|| "Open Sites to retry.".to_owned()))
        } else if !notes.is_empty() {
            (format!("Your draft \"{}\" needs your input", row.name), notes.join(" "))
        } else {
            (format!("Your draft \"{}\" is ready", row.name), String::new())
        };
        data.insert("notify".into(), json!({ "userIds": [user], "title": title, "body": body, "recordKind": GENERATION_KIND, "recordId": row.id }));
    }
    ctx.activity.event(BusinessEventInput::new(if done { "sites.generation.done" } else { "sites.generation.failed" }, data));
}

fn note(state: &mut RunState, words: String) {
    state.notes.get_or_insert_with(Vec::new).push(words);
}

fn made_for(row: &GenerationRow, state: &RunState) -> Option<MadeFor> {
    match &state.asked_by {
        Some(by) => Some(MadeFor { kind: by.kind.clone(), id: by.id.clone() }),
        None => row.user_id.as_ref().map(|id| MadeFor { kind: "user".to_owned(), id: id.clone() }),
    }
}

#[derive(PartialEq)]
enum Saved {
    Saved,
    Locked,
    Theirs,
}

async fn save_page(ctx: &Ctx, all: &Deps, place: &Place, row: &GenerationRow, state: &mut RunState, index: usize, summary: String) -> Result<Saved, Error> {
    let plan = state.plan().to_vec();
    let (Some(page), Some(project_id)) = (plan.get(index), state.project_id.clone()) else { return Err(Error::other(format!("a drafted project has no page {index} to save"))) };
    let db = db_of(ctx)?;
    let now = now_iso(ctx);
    let project = require_project(db, place, &project_id, &now, LoadOptions { lock: true, ..LoadOptions::default() }).await?;
    let path = page_path(&page.id);
    let current = project.files.get(&path).and_then(Value::as_str).map(str::to_owned);
    let saved = state.saved.as_ref().and_then(|s| s.get(index)).cloned().flatten();
    let theirs = state.theirs().contains(&page.id);
    if theirs || current.is_none() || saved.as_ref().is_some_and(|s| current.as_deref().map(hash_of).as_ref() != Some(s)) {
        state.pending = Some(with_at(state.pending.as_ref(), plan.len(), index, None));
        if !theirs {
            state.theirs.get_or_insert_with(Vec::new).push(page.id.clone());
        }
        state.set_reviewed(index);
        return Ok(Saved::Theirs);
    }
    let current = current.unwrap_or_default();
    if let Err(error) = check_locks(ctx, db, place, &project.id, std::slice::from_ref(&page.id), &now, made_for(row, state).as_ref()).await {
        if error.as_tool().is_some_and(|t| t.code == ErrorCode::InvalidInput) {
            state.pending = Some(with_at(state.pending.as_ref(), plan.len(), index, Some(iso_ms(ctx.now() + LOCK_WAIT_MS))));
            return Ok(Saved::Locked);
        }
        return Err(error);
    }
    let lib = library(&all.renderer).await?;
    let text = page_text(lib, state, index, &js::slice(&now, 0, Some(4)))?;
    if text == current {
        state.saved = Some(with_at(state.saved.as_ref(), plan.len(), index, Some(hash_of(&current))));
        state.pending = Some(with_at(state.pending.as_ref(), plan.len(), index, None));
        return Ok(Saved::Saved);
    }
    let mut files: Files = project.files.clone();
    files.insert(path.clone(), json!(text));
    let after = save_files(ctx, &all.renderer, db, place, &project, &files, &now, SaveOptions { summary, upload: false, name: None, restored_from: None, map: None, expected_version: None }).await?;
    let written = after.files.get(&path).and_then(Value::as_str).map_or_else(|| text.clone(), str::to_owned);
    state.saved = Some(with_at(state.saved.as_ref(), plan.len(), index, Some(hash_of(&written))));
    state.pending = Some(with_at(state.pending.as_ref(), plan.len(), index, None));
    Ok(Saved::Saved)
}

fn kept_theirs(state: &mut RunState, index: usize, what: &str) {
    let title = state.plan().get(index).map_or_else(|| "A page".to_owned(), |p| p.title.clone());
    note(state, format!("{title} was changed in the editor while the AI worked on it, so {what} was not saved over it."));
}

fn holds_form(aim: &PageGoal) -> Option<String> {
    let holds = aim.holds.as_ref()?;
    if holds.get("type").and_then(Value::as_str) != Some("form") {
        return None;
    }
    holds.get("props").and_then(|p| p.get("formId")).and_then(Value::as_str).map(str::to_owned)
}

fn button_words(state: &RunState, index: usize) -> Vec<String> {
    state.draft(index).map(|d| d.sections.iter().map(|s| s.get("buttonText").and_then(Value::as_str).map(|t| js::trim(t).to_owned()).unwrap_or_default()).collect()).unwrap_or_default()
}

async fn form_words(ctx: &Ctx, state: &mut RunState, index: usize) -> Result<(), Error> {
    let aim = goal_of(state, index);
    let Some(which) = holds_form(&aim) else { return Ok(()) };
    if state.form_words.as_ref().is_some_and(|w| w.contains(&which)) {
        return Ok(());
    }
    state.form_words.get_or_insert_with(Vec::new).push(which.clone());
    let form_id = state.forms.as_ref().and_then(|f| f.get(&which)).cloned();
    let words = button_words(state, index).into_iter().find(|w| !w.is_empty());
    let (Some(form_id), Some(words)) = (form_id, words) else { return Ok(()) };
    let mut input = Map::new();
    input.insert("id".into(), json!(form_id));
    input.insert("submitText".into(), json!(js::slice(&words, 0, Some(60))));
    if state.may_publish == Some(true) {
        input.insert("publish".into(), json!(true));
    }
    ctx.tools().call("sites.forms.update", Value::Object(input)).await?;
    Ok(())
}

async fn after_text(ctx: &Ctx, all: &Deps, place: &Place, row: &GenerationRow, state: &mut RunState, unit: &Unit) -> Result<(), Error> {
    let (Unit::Draft(index) | Unit::Review(index)) = unit else { return Ok(()) };
    let Some(title) = state.plan().get(*index).map(|p| p.title.clone()) else { return Ok(()) };
    let drafting = matches!(unit, Unit::Draft(_));
    if drafting {
        form_words(ctx, state, *index).await?;
    }
    let summary = if drafting { format!("AI wrote {title}") } else { format!("AI reviewed {title}") };
    if save_page(ctx, all, place, row, state, *index, summary).await? == Saved::Theirs {
        kept_theirs(state, *index, if drafting { "the AI's draft" } else { "the AI's review" });
    }
    Ok(())
}

async fn setup(ctx: &Ctx, all: &Deps, place: &Place, state: &mut RunState) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let plan = state.plan().to_vec();
    let business = state.business_or_prompt();
    let goals: Vec<PageGoal> = (0..plan.len()).map(|i| goal_of(state, i)).collect();
    for (which, label) in [(SIGNUP_FORM, "sign-up"), (CONTACT_FORM, "contact")] {
        if state.forms.as_ref().is_some_and(|f| f.contains_key(which)) {
            continue;
        }
        let holding: Vec<usize> = (0..plan.len()).filter(|i| holds_form(&goals[*i]).as_deref() == Some(which)).collect();
        if holding.is_empty() {
            continue;
        }
        let words: Vec<String> = holding.iter().flat_map(|i| button_words(state, *i)).filter(|w| !w.is_empty()).collect();
        let first = holding[0];
        let kinds: Vec<String> = holding.iter().map(|i| plan[*i].kind.clone()).collect();
        let submit = words.first().cloned().unwrap_or_else(|| goals[first].label.clone());
        let id = form_for(ctx, &format!("{business}: {label}"), &kinds, &submit, state.may_publish == Some(true)).await?;
        state.forms.get_or_insert_with(BTreeMap::new).insert(which.to_owned(), id);
        if !words.is_empty() {
            state.form_words.get_or_insert_with(Vec::new).push(which.to_owned());
        }
    }
    let id = new_id();
    let now = now_iso(ctx);
    let mut files: Files = start_files(&state.type_, &business, &id, &state.brand, None, &[], None);
    let site = site_of(&files);
    for entry in site.get("pages").and_then(Value::as_array).into_iter().flatten() {
        files.shift_remove(&page_path(entry.get("id").and_then(Value::as_str).unwrap_or("")));
    }
    let lib = library(&all.renderer).await?;
    let year = js::slice(&now, 0, Some(4));
    let texts: Vec<String> = (0..plan.len()).map(|i| page_text(lib, state, i, &year)).collect::<Result<_, _>>()?;
    for (i, page) in plan.iter().enumerate() {
        files.insert(page_path(&page.id), json!(texts[i]));
    }
    let mut site = site.as_object().cloned().unwrap_or_default();
    site.insert("pages".into(), Value::Array(plan.iter().map(|p| json!({ "id": p.id, "name": p.title, "path": p.path })).collect()));
    site.insert("notFound".into(), Value::Null);
    files.insert(SITE_FILE.to_owned(), json!(write_json(&Value::Object(site))));
    checked(&all.renderer, &files, None).await?;
    let name = state.name.clone().unwrap_or_else(|| business.clone());
    insert_new_project(ctx, db, place, &id, NewProject { name: &name, type_: &state.type_, origin: json!({ "kind": "blank" }) }, &files, &now).await?;
    state.project_id = Some(id);
    state.saved = Some(texts.iter().map(|t| Some(hash_of(t))).collect());
    state.pending = Some(plan.iter().map(|_| None).collect());
    state.theirs = Some(Vec::new());
    Ok(())
}

async fn save_again(ctx: &Ctx, all: &Deps, place: &Place, row: &GenerationRow, state: &mut RunState, index: usize) -> Result<(), Error> {
    let title = state.plan().get(index).map_or_else(|| "a page".to_owned(), |p| p.title.clone());
    if save_page(ctx, all, place, row, state, index, format!("AI wrote {title}")).await? == Saved::Theirs {
        kept_theirs(state, index, "the AI's version");
    }
    Ok(())
}

fn picture_ask(state: &RunState, want: &Want) -> (String, String) {
    let prompt = js::slice(&format!("{} A real photograph for the website of {}: natural light, true to life, no text, letters or logos.", want.prompt, state.business_or_prompt()), 0, Some(4_000));
    let title = state.plan().get(want.page).map_or_else(|| "Picture".to_owned(), |p| p.title.clone());
    (prompt, js::slice(&format!("{title}.png"), 0, Some(255)))
}

async fn take_picture(ctx: &Ctx, all: &Deps, place: &Place, row: &GenerationRow, state: &mut RunState, want: &Want, url: Option<String>, why: Option<&str>) -> Result<(), Error> {
    let Some(page) = state.plan().get(want.page).cloned() else { return Ok(()) };
    let Some(url) = url else {
        state.pictured.get_or_insert_with(BTreeMap::new).insert(want.key.clone(), "failed".to_owned());
        state.missed.get_or_insert_with(Vec::new).push(want.key.clone());
        if let Some(why) = why {
            state.missed_why.get_or_insert_with(Vec::new).push(why.to_owned());
        }
        return Ok(());
    };
    state.pictured.get_or_insert_with(BTreeMap::new).insert(want.key.clone(), "made".to_owned());
    state.images.get_or_insert_with(BTreeMap::new).entry(page.id.clone()).or_default().insert(want.index.to_string(), url);
    if save_page(ctx, all, place, row, state, want.page, format!("AI added a picture to {}", page.title)).await? == Saved::Theirs {
        note(state, format!("A picture made for {} is in the media library: the page was changed in the editor, so it was not put on it.", page.title));
    }
    Ok(())
}

fn hard_refusal(error: Error) -> Error {
    match error {
        Error::Tool(tool) if tool.code == ErrorCode::InvalidInput => Error::Tool(tool),
        Error::Tool(tool) => draft_refusal(&tool).into(),
        other => other,
    }
}

async fn work(ctx: &Ctx, all: &Deps, place: &Place, row: &GenerationRow, budget: i64, finish_by: i64, background: bool) -> Result<(GenerationRow, i64), Error> {
    let mut state = run_of(&row.state)?;
    let started = ctx.now();
    let mut at = ctx.now();
    let lib = library(&all.renderer).await?;
    let tools = ctx.tools();
    while ctx.now() - started < budget && !(background && state.plan.is_some()) {
        let Some(unit) = text_unit_of(&state) else { break };
        let Some(ask) = text_ask(lib, &tools, &state, &unit).await? else { break };
        let model = ModelAsk { brief: ask.brief.clone(), schema: Some(ask.schema.clone()), turn: Some(turn_of(&row.id, &state)), thinking: ask.thinking, ..ModelAsk::default() };
        let tried = match ask_model(ctx, &model).await {
            Ok(reply) => {
                if let Ok(cost) = serde_json::from_value(reply["usage"]["cost"].clone()) {
                    state.costs.insert(format!("unit-{}-{}-1", state.attempt_key(), unit.key()), cost);
                }
                answer_json(reply["suggestion"].as_str().unwrap_or_default()).and_then(|answer| apply_text(&mut state, &unit, &ask, &answer))
            },
            Err(error) => Err(error),
        };
        if let Err(error) = tried {
            if !retried(&error) {
                return Err(hard_refusal(error));
            }
            let next = ctx.now() + BACKOFF_MS[0];
            state.tries = Some(Tries { unit: unit.key(), count: 1, next: iso_ms(next) });
            at = next;
            break;
        }
        state.tries = None;
        state.kept = Some(true);
    }
    if state.plan.is_some() && state.project_id.is_none() {
        setup(ctx, all, place, &mut state).await?;
    }
    if state.project_id.is_some() && state.tries.is_none() && matches!(next_unit(&state, ctx.now()), Unit::Finish) && ctx.now() - started < finish_by {
        save(ctx, place, row, "running", &value_of(&state), None).await?;
        call(&tools, FINISH_TOOL, json!({ "id": row.id, "background": false })).await?.map_err(Error::from)?;
        return Ok((require_generation(db_of(ctx)?, place, &row.id, true).await?, at));
    }
    Ok((save(ctx, place, row, "running", &value_of(&state), None).await?, at))
}

fn generate_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let type_ = input.get("type").and_then(Value::as_str).unwrap_or("");
    let pages = pages_for(type_, input.get("pages").and_then(Value::as_i64), input.get("prompt").and_then(Value::as_str).unwrap_or(""));
    if input.get("confirm").and_then(Value::as_bool) == Some(true) {
        return draft_estimate(1 + 2 * pages, images_for(pages), format!("Drafting a {pages}-page {type_} with AI"), price);
    }
    CostEstimate { amount_micros: 0, currency: "USD".to_owned(), description: "The cost of drafting, answered without spending".to_owned() }
}

async fn running_count(db: &Db, place: &Place) -> Result<i64, Error> {
    let row = one(db, "SELECT count(*) AS n FROM sites_generations WHERE sub_account_id = $1 AND account_id = $2 AND status = 'running' AND state->>'kind' IS DISTINCT FROM 'studio'", params![&place.sub_account_id, &place.account_id]).await?;
    Ok(row.and_then(|r| r.i64("n")).unwrap_or(0))
}

async fn generate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let type_ = input.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
    if !PROJECT_TYPES.contains(&type_.as_str()) {
        return Err(refuse(&[Problem { path: "type".to_owned(), message: format!("There is no project type \"{type_}\".") }]));
    }
    let prompt = input.get("prompt").and_then(Value::as_str).unwrap_or("").to_owned();
    let count = pages_for(&type_, input.get("pages").and_then(Value::as_i64), &prompt);
    let cost = draft_cost(&ctx, 1 + 2 * count, images_for(count)).await?;
    if input.get("confirm").and_then(Value::as_bool) != Some(true) {
        return Ok(kept(&ctx, json!({ "cost": cost, "project": null, "generation": null, "reservationId": null })));
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let host = request_host(&ctx).await?;
    let calendar_id = input.get("calendarId").and_then(Value::as_str).map(str::to_owned);
    if let Some(calendar_id) = &calendar_id
        && !bookable(&ctx.tools(), host.as_deref()).await?.iter().any(|c| &c.id == calendar_id)
    {
        return Err(invalid("calendarId", "Choose a Calendar here that has a booking page (calendars.list).").into());
    }
    if running_count(db, &place).await? >= MOST_RUNNING {
        return Err(invalid("confirm", &format!("{MOST_RUNNING} drafts are being written here already; start this one when one of them is done (sites.generations.list).")).into());
    }
    if crate::format::is_site(&type_) {
        require_site_room(&ctx, db, &place, "type").await?;
    }
    let hold = hold_run(&ctx, 1 + 2 * count).await?;
    let mut brand = brand_styles(&ctx).await?;
    for font in ["font.body", "font.heading"] {
        if brand.get(font).is_none_or(|f| f.as_str() == Some(PLAIN_FONT)) {
            brand.insert(font.to_owned(), json!(SYSTEM_FONT));
        }
    }
    let state = RunState {
        type_: type_.clone(),
        prompt: prompt.clone(),
        count,
        brand,
        host,
        business: None,
        name: None,
        calendar_id,
        calendar: None,
        sends: None,
        minutes: None,
        notes: None,
        plan: None,
        drafts: Vec::new(),
        reviewed: Vec::new(),
        done: None,
        attempt: Some(1),
        kept: None,
        project_id: None,
        finished: None,
        asked_by: Some(AskedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() }),
        may_publish: Some(ctx.services.may_do(MODULE, RoleAction::Publish).await?),
        forms: None,
        form_words: None,
        saved: None,
        pending: None,
        theirs: None,
        images: None,
        pictured: None,
        missed: None,
        missed_why: None,
        answers: None,
        costs: BTreeMap::new(),
        tries: None,
        failed_page: None,
        claim: None,
    };
    let mut state_value = value_of(&state);
    if let Some(object) = state_value.as_object_mut() {
        object.insert("calendarId".into(), json!(state.calendar_id));
    }
    let id = new_id();
    let user = acting_user(&ctx.tenant);
    let sql = format!("INSERT INTO sites_generations (sub_account_id, account_id, id, status, name, state, user_id, created_at, updated_at) VALUES ($1, $2, $3, 'running', $4, $5, $6, $7, $7) {RETURNING}");
    let made = one(db, &sql, &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id.as_str()), Param::from(collapse(&prompt)), Param::json(&state_value), opt(user.as_deref()), Param::from(now_iso(&ctx))])
        .await?
        .ok_or_else(|| Error::other("a new generation came back empty"))?;
    let made = generation_row(&made);
    changed(&ctx, GENERATION_KIND, &id, None, (&logged_of(&made), 1));
    let (row, at) = work(&ctx, &all, &place, &made, REQUEST_MS, FINISH_BY_MS, input.get("background").and_then(Value::as_bool) == Some(true)).await?;
    if row.status == "running" {
        plan_step(db, &id, ctx.now(), at).await?;
    }
    release_run(&ctx, &format!("generate:{id}"), hold.as_deref()).await?;
    let project = match (&row.status[..], &row.project_id) {
        ("done", Some(project_id)) => project_out(&all, &require_project(db, &place, project_id, &now_iso(&ctx), LoadOptions::default()).await?).await?,
        _ => Value::Null,
    };
    Ok(json!({ "cost": cost, "project": project, "generation": generation_out(&row, Some(ctx.now()))?, "reservationId": hold }))
}

async fn finish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    let before = require_generation(db, &place, id, true).await?;
    let waiting = || invalid("id", "This draft is not waiting to be finished.");
    if is_studio(&before.state) || before.status != "running" {
        return Err(waiting().into());
    }
    let mut state = run_of(&before.state)?;
    if state.project_id.is_none() || state.finished == Some(true) {
        return Err(waiting().into());
    }
    let project_id = state.project_id.clone().unwrap_or_default();
    settle_turn(&ctx, &turn_of(&before.id, &state).id, true).await?;
    let blanks: usize = (0..state.drafts.len()).filter_map(|i| state.draft(i)).map(|d| placeholders_in(&d)).sum();
    let missed = state.missed.clone().unwrap_or_default();
    let wanted = picture_wants(&state).len();
    let mut notes = state.notes.clone().unwrap_or_default();
    if !missed.is_empty() {
        let mut why: Vec<String> = Vec::new();
        for w in state.missed_why.clone().unwrap_or_default() {
            if !why.contains(&w) {
                why.push(w);
            }
        }
        let said = listed(&why);
        notes.push(format!("{} of {wanted} pictures could not be made: {}. Add one in the editor or retry.", missed.len(), if said.is_empty() { "the picture service was busy".to_owned() } else { said }));
    }
    if blanks > 0 {
        notes.push(format!("Fill the {blanks} placeholder{} in square brackets (a phone number, a date) before you publish.", if blanks == 1 { "" } else { "s" }));
    }
    state.notes = Some(notes);
    state.finished = Some(true);
    state.claim = None;
    state.tries = None;
    let row = save(&ctx, &place, &before, "done", &result_state(&ctx, &place, id, &state).await?, None).await?;
    if input.get("background").and_then(Value::as_bool) == Some(true) {
        tell(&ctx, &row);
    }
    Ok(json!({ "projectId": project_id }))
}

async fn keep_answer(ctx: &Ctx, id: &str, key: &str, token: &str, answer: &str, cost: &Value) -> Result<bool, Error> {
    let place = place_of(&ctx.tenant)?;
    let updated = db_of(ctx)?
        .execute(
            "UPDATE sites_generations SET state = jsonb_set(state, '{answers}', coalesce(state->'answers', '{}'::jsonb) || jsonb_build_object($4::text, $5::text))
            || CASE WHEN $7::text = '' THEN '{}'::jsonb ELSE jsonb_build_object('costs', coalesce(state->'costs', '{}'::jsonb) || jsonb_build_object($4::text, $7::text::jsonb)) END
        WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'running' AND state->>'kind' IS DISTINCT FROM 'studio' AND state->'claim'->>'token' = $6",
            params![&place.sub_account_id, &place.account_id, id, key, answer, token, if cost.is_object() { cost.to_string() } else { String::new() }],
        )
        .await?;
    Ok(updated > 0)
}

async fn picture(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let made = must(&ctx, MEDIA, json!({ "prompt": text("prompt"), "name": text("name") })).await?;
    let Some(url) = made.get("file").and_then(|f| f.get("publicUrl")).and_then(Value::as_str).map(str::to_owned) else {
        return Err(ToolError::internal("The picture was made but has no public address.").into());
    };
    if !keep_answer(&ctx, &text("id"), &text("key"), &text("token"), &url, &made["cost"]).await? {
        return Err(invalid("token", "This draft is no longer this step's to work, so its picture was not kept and nothing was charged.").into());
    }
    Ok(json!({ "url": url }))
}

async fn answer(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let kept_it = keep_answer(&ctx, &text("id"), &text("key"), &text("token"), &text("answer"), &input["cost"]).await?;
    Ok(kept(&ctx, json!({ "kept": kept_it })))
}

fn error_body(error: &Error) -> Value {
    match error.as_tool() {
        Some(tool) => value_of(tool),
        None => json!({ "code": "internal", "message": error.to_string() }),
    }
}

fn tool_error_of(body: &Value) -> ToolError {
    serde_json::from_value(body.clone()).unwrap_or_else(|_| ToolError::internal(body.get("message").and_then(Value::as_str).unwrap_or("")))
}

fn outside_options() -> Option<OutsideOptions> {
    Some(OutsideOptions { limit_seconds: Some((STUDIO_CLAIM_MS / 1000) as u64), again: Ok(OutsideAgain::KeptAnswers) })
}

async fn studio_step(ctx: &Ctx, all: &Deps, place: &Place, before: &GenerationRow) -> Result<Value, Error> {
    let state = studio_state(&before.state)?;
    let turn = studio_turn(&before.id);
    if let Some(until) = state.claim.as_ref().and_then(|c| c.get("until")).and_then(Value::as_str)
        && parse_ms(until) > ctx.now() as f64
    {
        return Ok(idle(ctx, "Another step is working this run."));
    }
    let attempt = state.attempt.unwrap_or(0) + 1;
    let fixing = state.problems.as_ref().is_some_and(|p| !p.is_empty());
    let token = new_id();
    let mut working = state.clone();
    working.stage = Some(if fixing { "fixing" } else { "writing" }.to_owned());
    working.stage_at = Some(now_iso(ctx));
    working.attempt = Some(attempt);
    working.claim = Some(json!({ "token": token, "until": iso_ms(ctx.now() + STUDIO_CLAIM_MS) }));
    let db = db_of(ctx)?;
    db.query("UPDATE sites_generations SET state = $4, updated_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(before.id.as_str()), Param::json(&value_of(&working)), Param::from(now_iso(ctx))]).await?;
    let fail = |message: String, row: GenerationRow| {
        let turn = turn.clone();
        async move {
            ctx.tools().call(SETTLE, json!({ "turnId": turn, "charge": false })).await?;
            cancel_events(db, &step_key(&row.id)).await?;
            let mut ended = row.state.clone();
            if let Some(object) = ended.as_object_mut() {
                object.insert("claim".into(), Value::Null);
            }
            let ended = save(ctx, place, &row, "failed", &ended, Some(&js::slice(&message, 0, Some(2000)))).await?;
            Ok::<Value, Error>(step_out(Some(generation_out(&ended, Some(ctx.now()))?), None))
        }
    };
    let prep = match prepare_studio(ctx, all, place, &working, 0).await {
        Ok(prep) => prep,
        Err(error) => return fail(error.as_tool().map_or_else(|| "The AI studio could not read the page.".to_owned(), |t| t.message.clone()), before.clone()).await,
    };
    let problems = if fixing { working.problems.clone() } else { None };
    let ask = studio_ask(&prep, &working, problems.as_deref(), &AskOptions { turn: Some((turn.clone(), 6)), key: Some(format!("studio-{attempt}")), timeout_ms: Some(STUDIO_MODEL_MS), images: Vec::new() });
    let asked = ctx
        .services
        .outside(
            Box::new(move |tools| {
                Box::pin(async move {
                    Ok(match ask_studio(&tools, &ask).await {
                        Ok(answer) => json!({ "answer": value_of(&answer) }),
                        Err(error) => json!({ "failure": error.as_tool().map_or_else(|| "The AI could not answer.".to_owned(), |t| t.message.clone()) }),
                    })
                })
            }),
            outside_options(),
        )
        .await?;
    queue_on(db, &before.id).await?;
    let Some(now_row) = locked(db, place, &before.id).await? else {
        ctx.tools().call(SETTLE, json!({ "turnId": turn, "charge": false })).await?;
        return Ok(idle(ctx, "Undone while it ran."));
    };
    let now_state = studio_state(&now_row.state)?;
    let token_now = now_state.claim.as_ref().and_then(|c| c.get("token")).and_then(Value::as_str);
    if now_row.status != "running" || token_now != Some(token.as_str()) {
        if now_row.status != "running" {
            ctx.tools().call(SETTLE, json!({ "turnId": turn, "charge": false })).await?;
        }
        return Ok(idle(ctx, "Discarded while it ran."));
    }
    if let Some(failure) = asked.get("failure").and_then(Value::as_str) {
        return fail(format!("{failure} Nothing was changed or charged; ask again."), now_row).await;
    }
    let got = asked.get("answer").and_then(|a| serde_json::from_value(a.clone()).ok()).unwrap_or_else(empty_answer);
    let settled = judge_studio(all, &prep, &working, &got, fixing).await?;
    if !settled.problems.is_empty() && got.question.is_none() && !fixing {
        let mut next = now_state.clone();
        next.problems = Some(settled.problems.clone());
        next.claim = Some(Value::Null);
        db.query("UPDATE sites_generations SET state = $4, updated_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(now_row.id.as_str()), Param::json(&value_of(&next)), Param::from(now_iso(ctx))]).await?;
        plan_step(db, &now_row.id, ctx.now(), ctx.now()).await?;
        return Ok(idle(ctx, "Asking again with what did not fit."));
    }
    let ran = call(&ctx.tools(), STUDIO_RUN, json!({ "id": now_row.id, "answer": madops_base::json::stringify(&value_of(&got)), "fixing": fixing })).await?;
    if let Err(error) = ran {
        return fail(error.message, now_row).await;
    }
    ctx.tools().call(SETTLE, json!({ "turnId": turn, "charge": true })).await?;
    cancel_events(db, &step_key(&now_row.id)).await?;
    Ok(step_out(Some(generation_out(&require_generation(db, place, &now_row.id, false).await?, Some(ctx.now()))?), None))
}

struct Beat(tokio::task::JoinHandle<()>);

impl Drop for Beat {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn heartbeat(platform: Platform, tenant: TenantContext, place: Place, id: String, token: String) -> Beat {
    Beat(tokio::spawn(async move {
        let every = Duration::from_millis(RENEW_MS);
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticks.tick().await;
            let now = platform.now();
            let (p, i, t) = (place.clone(), id.clone(), token.clone());
            let renewed = platform
                .database
                .with_tenant(&tenant, &TxOptions::default(), |db| async move {
                    let renewed = db
                        .execute(
                            "UPDATE sites_generations SET state = jsonb_set(state, '{claim,until}', to_jsonb($5::text))
            WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'running' AND state->'claim'->>'token' = $4",
                            params![&p.sub_account_id, &p.account_id, &i, &t, iso_ms(now + LEASE_MS)],
                        )
                        .await?;
                    if renewed == 0 {
                        return Ok(());
                    }
                    db.execute("SAVEPOINT sites_rescue", params![]).await?;
                    match plan_step(&db, &i, now, now + RESCUE_MS).await {
                        Ok(()) => {
                            db.execute("RELEASE SAVEPOINT sites_rescue", params![]).await?;
                        }
                        Err(error) => {
                            db.execute("ROLLBACK TO SAVEPOINT sites_rescue", params![]).await?;
                            eprintln!("{}", json!({ "message": "sites.generation rescue not planned again", "id": i, "error": error.to_string() }));
                        }
                    }
                    Ok::<(), Error>(())
                })
                .await;
            if let Err(error) = renewed {
                eprintln!("{}", json!({ "message": "sites.generation lease not renewed", "id": id, "error": error.to_string() }));
            }
        }
    }))
}

enum Work {
    Text { brief: String, schema: Value, thinking: Option<&'static str>, turn: Turn, key: String },
    Picture { prompt: String, name: String, key: String },
}

async fn claimed(ctx: &Ctx, all: &Deps, place: &Place, before: &GenerationRow, working: &mut RunState, job: Work) -> Result<Result<(GenerationRow, Value), Value>, Error> {
    if let Some(claim) = &working.claim {
        eprintln!("{}", json!({ "message": "sites.generation step taken over", "generation": before.id, "lapsedAt": claim.until }));
    }
    let token = new_id();
    working.claim = Some(Claim { token: token.clone(), until: iso_ms(ctx.now() + LEASE_MS) });
    let db = db_of(ctx)?;
    db.query("UPDATE sites_generations SET state = $4, updated_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(before.id.as_str()), Param::json(&value_of(working)), Param::from(now_iso(ctx))]).await?;
    plan_step(db, &before.id, ctx.now(), ctx.now() + LEASE_MS + 2_000).await?;
    let (platform, tenant, here, id, held) = (all.platform.clone(), ctx.tenant.clone(), place.clone(), before.id.clone(), token.clone());
    let got = ctx
        .services
        .outside(
            Box::new(move |tools| {
                Box::pin(async move {
                    let _beat = heartbeat(platform, tenant, here, id.clone(), held.clone());
                    let got: Result<Value, Error> = async {
                        Ok(match job {
                            Work::Text { brief, schema, thinking, turn, key } => {
                                let ask = ModelAsk { brief, schema: Some(schema), turn: Some(turn), platform: true, timeout_ms: Some(STUDIO_MODEL_MS), key: Some(key.clone()), thinking, ..ModelAsk::default() };
                                match ask_model_by(&tools, &ask).await {
                                    Err(error) => json!({ "error": error_body(&error) }),
                                    Ok(answer) => {
                                        let suggestion = answer.get("suggestion").and_then(Value::as_str).unwrap_or("").to_owned();
                                        let call_id = answer.get("callId").and_then(Value::as_str).map(str::to_owned);
                                        let kept_it = match tools.call(ANSWER_TOOL, json!({ "id": id, "key": key, "token": held, "answer": suggestion, "cost": answer["usage"]["cost"] })).await? {
                                            CallResult::Ok { data, .. } => data.get("kept") == Some(&Value::Bool(true)),
                                            CallResult::Err(_) => false,
                                        };
                                        match call_id {
                                            Some(call_id) if !kept_it => json!({ "suggestion": suggestion, "lost": call_id }),
                                            _ => json!({ "suggestion": suggestion }),
                                        }
                                    }
                                }
                            }
                            Work::Picture { prompt, name, key } => {
                                let options = NestedCallOptions { key: Some(key.clone()), ..NestedCallOptions::default() };
                                match tools.call_with(PICTURE_TOOL, json!({ "prompt": prompt, "name": name, "id": id, "key": key, "token": held }), options).await? {
                                    CallResult::Ok { data, .. } => json!({ "url": data.get("url").cloned().unwrap_or(Value::Null) }),
                                    CallResult::Err(error) => json!({ "error": value_of(&error) }),
                                }
                            }
                        })
                    }
                    .await;
                    got
                })
            }),
            outside_options(),
        )
        .await?;
    queue_on(db, &before.id).await?;
    let now_row = require_generation(db, place, &before.id, true).await?;
    let token_now = now_row.state.get("claim").and_then(|c| c.get("token")).and_then(Value::as_str);
    if now_row.status != "running" || token_now != Some(token.as_str()) {
        if let Some(call_id) = got.get("lost").and_then(Value::as_str) {
            call(&ctx.tools(), SETTLE, json!({ "turnId": turn_of(&now_row.id, working).id, "charge": false, "callId": call_id })).await?.map_err(Error::from)?;
        }
        if now_row.status == "discarded" {
            drop_run(ctx, &now_row.id, working).await?;
        }
        return Ok(Err(idle(ctx, "Discarded while it ran.")));
    }
    working.claim = None;
    working.costs = run_of(&now_row.state)?.costs;
    Ok(Ok((now_row, got)))
}

async fn go_on(ctx: &Ctx, place: &Place, row: &GenerationRow, state: &RunState, at: i64) -> Result<Value, Error> {
    let mut next = state.clone();
    next.claim = None;
    let saved = save(ctx, place, row, "running", &value_of(&next), None).await?;
    plan_step(db_of(ctx)?, &saved.id, ctx.now(), at).await?;
    let answered = step_out(Some(generation_out(&saved, Some(ctx.now()))?), None);
    Ok(if ctx.activity.recorded() { answered } else { kept(ctx, answered) })
}

async fn stop(ctx: &Ctx, place: &Place, row: &GenerationRow, state: &RunState, error: &Error, unit: &Unit, tries: i64) -> Result<Value, Error> {
    settle_try(ctx, &row.id, state).await?;
    let failed_page = match unit {
        Unit::Draft(page) | Unit::Review(page) | Unit::Save(page) => Some(*page as i64),
        Unit::Picture(want) => Some(want.page as i64),
        _ => None,
    };
    let words = stopped_by(error, state, unit, tries);
    let mut ended = state.clone();
    ended.claim = None;
    ended.tries = None;
    ended.failed_page = failed_page;
    ended.attempt = Some(state.attempt.unwrap_or(0) + 1);
    if state.kept != Some(true) {
        let waived = format!("unit-{}-", state.attempt_key());
        ended.costs.retain(|key, _| !key.starts_with(&waived));
    }
    ended.kept = Some(false);
    let ended = save(ctx, place, row, "failed", &result_state(ctx, place, &row.id, &ended).await?, Some(&words)).await?;
    tell(ctx, &ended);
    cancel_events(db_of(ctx)?, &step_key(&ended.id)).await?;
    Ok(step_out(Some(generation_out(&ended, Some(ctx.now()))?), None))
}

async fn failed_try(ctx: &Ctx, place: &Place, row: &GenerationRow, state: &RunState, error: &Error, unit: &Unit, try_no: i64) -> Result<Value, Error> {
    if !retried(error) || try_no >= MOST_TRIES {
        return stop(ctx, place, row, state, error, unit, try_no).await;
    }
    let next = ctx.now() + BACKOFF_MS.get((try_no - 1) as usize).copied().unwrap_or(240_000);
    eprintln!("{}", json!({ "message": "sites.generation trying again", "unit": unit.key(), "try": try_no, "error": error.as_tool().map_or_else(|| json!(error.to_string()), value_of) }));
    let mut tried = state.clone();
    tried.tries = Some(Tries { unit: unit.key(), count: try_no, next: iso_ms(next) });
    go_on(ctx, place, row, &tried, next).await
}

async fn text_step(ctx: &Ctx, all: &Deps, place: &Place, before: &GenerationRow, unit: Unit) -> Result<Value, Error> {
    let mut working = run_of(&before.state)?;
    let lib = library(&all.renderer).await?;
    let ask = match text_ask(lib, &ctx.tools(), &working, &unit).await {
        Ok(ask) => ask,
        Err(error) => return stop(ctx, place, before, &working, &error, &unit, 0).await,
    };
    let Some(ask) = ask else { return Ok(idle(ctx, "Nothing to ask.")) };
    let key = unit.key();
    let try_no = tries_of(&working, &key) + 1;
    let turn = turn_of(&before.id, &working);
    let answer_key = format!("unit-{}-{key}-{try_no}", working.attempt_key());
    let (now_row, asked) = match working.answers.as_ref().and_then(|a| a.get(&answer_key)).cloned() {
        Some(left) => (before.clone(), json!({ "suggestion": left })),
        None => {
            let job = Work::Text { brief: ask.brief.clone(), schema: ask.schema.clone(), thinking: ask.thinking, turn, key: answer_key.clone() };
            match claimed(ctx, all, place, before, &mut working, job).await? {
                Ok(got) => got,
                Err(skipped) => return Ok(skipped),
            }
        }
    };
    working.answers = Some(without_key(working.answers.as_ref(), &answer_key));
    let unchanged = working.clone();
    let applied = match asked.get("error") {
        Some(body) => Err(Error::from(tool_error_of(body))),
        None => answer_json(asked.get("suggestion").and_then(Value::as_str).unwrap_or("")).and_then(|answer| apply_text(&mut working, &unit, &ask, &answer)),
    };
    if let Err(error) = applied {
        return failed_try(ctx, place, &now_row, &unchanged, &error, &unit, try_no).await;
    }
    working.tries = None;
    working.kept = Some(true);
    if let Err(error) = after_text(ctx, all, place, &now_row, &mut working, &unit).await {
        return stop(ctx, place, &now_row, &unchanged, &error, &unit, 0).await;
    }
    go_on(ctx, place, &now_row, &working, ctx.now()).await
}

async fn picture_step(ctx: &Ctx, all: &Deps, place: &Place, before: &GenerationRow, want: Want) -> Result<Value, Error> {
    let mut working = run_of(&before.state)?;
    let (prompt, name) = picture_ask(&working, &want);
    let unit = format!("picture-{}", want.key);
    let try_no = tries_of(&working, &unit) + 1;
    let key = format!("picture-{}-{}{}", working.attempt_key(), want.key, if try_no == 1 { String::new() } else { format!("-{try_no}") });
    let (now_row, got) = match working.answers.as_ref().and_then(|a| a.get(&key)).cloned() {
        Some(left) => (before.clone(), json!({ "url": left })),
        None => match claimed(ctx, all, place, before, &mut working, Work::Picture { prompt, name, key: key.clone() }).await? {
            Ok(got) => got,
            Err(skipped) => return Ok(skipped),
        },
    };
    working.answers = Some(without_key(working.answers.as_ref(), &key));
    let failure = got.get("error").map(tool_error_of);
    if let Some(error) = &failure {
        eprintln!("{}", json!({ "message": "sites.generation picture not made", "picture": want.key, "try": try_no, "error": value_of(error) }));
        if matches!(error.code, ErrorCode::Internal | ErrorCode::OperationInProgress) && try_no < PICTURE_TRIES {
            let next = ctx.now() + BACKOFF_MS.get((try_no - 1) as usize).copied().unwrap_or(240_000);
            let mut tried = working.clone();
            tried.tries = Some(Tries { unit, count: try_no, next: iso_ms(next) });
            return go_on(ctx, place, &now_row, &tried, next).await;
        }
    }
    working.tries = None;
    let url = if failure.is_none() { got.get("url").and_then(Value::as_str).map(str::to_owned) } else { None };
    if let Err(error) = take_picture(ctx, all, place, &now_row, &mut working, &want, url, failure.as_ref().map(not_made)).await {
        return stop(ctx, place, &now_row, &working, &error, &Unit::Picture(want), 0).await;
    }
    go_on(ctx, place, &now_row, &working, ctx.now()).await
}

async fn inline_step(ctx: &Ctx, all: &Deps, place: &Place, before: &GenerationRow, unit: Unit) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let mut state = run_of(&before.state)?;
    if let Unit::Wait(until) = unit {
        plan_step(db, &before.id, ctx.now(), until).await?;
        return Ok(idle(ctx, "Waiting for a person to leave a page it saves."));
    }
    let done: Result<Option<Value>, Error> = async {
        match unit {
            Unit::Finish => {
                call(&ctx.tools(), FINISH_TOOL, json!({ "id": before.id, "background": true })).await?.map_err(Error::from)?;
                cancel_events(db, &step_key(&before.id)).await?;
                Ok(Some(step_out(Some(generation_out(&require_generation(db, place, &before.id, false).await?, Some(ctx.now()))?), None)))
            }
            Unit::Setup => setup(ctx, all, place, &mut state).await.map(|()| None),
            Unit::Save(page) => save_again(ctx, all, place, before, &mut state, page).await.map(|()| None),
            _ => Ok(None),
        }
    }
    .await;
    match done {
        Ok(Some(out)) => Ok(out),
        Ok(None) => go_on(ctx, place, before, &state, ctx.now()).await,
        Err(error) => stop(ctx, place, before, &state, &error, &unit, 0).await,
    }
}

async fn step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let skip = |skipped: &str| kept(&ctx, step_out(None, Some(skipped)));
    let id = input.get("data").and_then(|d| d.get("generationId")).and_then(Value::as_str).map(str::to_owned);
    if let Some(id) = &id {
        queue_on(db, id).await?;
    }
    if !take_due(db, input.get("eventId").and_then(Value::as_str).unwrap_or("")).await? {
        return Ok(skip("Not due, or taken already."));
    }
    let before = match &id {
        Some(id) => locked(db, &place, id).await?,
        None => None,
    };
    let Some(before) = before.filter(|b| b.status == "running") else { return Ok(skip("Not running.")) };
    let studio = is_studio(&before.state);
    plan_step(db, &before.id, ctx.now(), ctx.now() + if studio { STUDIO_RESCUE_MS } else { RESCUE_MS }).await?;
    if studio {
        return studio_step(&ctx, &all, &place, &before).await;
    }
    let run = run_of(&before.state)?;
    if let Some(claim) = &run.claim
        && parse_ms(&claim.until) > ctx.now() as f64
    {
        return Ok(skip("Another step is working this run."));
    }
    if run.finished == Some(true) {
        cancel_events(db, &step_key(&before.id)).await?;
        return Ok(skip("Delivered already."));
    }
    if let Some(tries) = &run.tries
        && parse_ms(&tries.next) > ctx.now() as f64
    {
        plan_step(db, &before.id, ctx.now(), parse_ms(&tries.next) as i64).await?;
        return Ok(skip("Waiting to ask the AI again."));
    }
    match next_unit(&run, ctx.now()) {
        unit if unit.is_text() => text_step(&ctx, &all, &place, &before, unit).await,
        Unit::Picture(want) => picture_step(&ctx, &all, &place, &before, want).await,
        unit => inline_step(&ctx, &all, &place, &before, unit).await,
    }
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = require_generation(db_of(&ctx)?, &place_of(&ctx.tenant)?, input.get("id").and_then(Value::as_str).unwrap_or(""), false).await?;
    if is_studio(&row.state) {
        return Err(not_found().into());
    }
    generation_out(&row, Some(ctx.now()))
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db_of(&ctx)?,
        &format!("{GENERATION} WHERE sub_account_id = $1 AND account_id = $2 AND state->>'kind' IS DISTINCT FROM 'studio' AND (status IN ('running', 'failed') OR (status = 'done' AND updated_at > $3)) ORDER BY created_at DESC LIMIT 20"),
        params![&place.sub_account_id, &place.account_id, iso_ms(ctx.now() - 86_400_000)],
    )
    .await?;
    let generations = found.iter().enumerate().map(|(index, row)| generation_out(&generation_row(row), Some(index as i64))).collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "generations": generations }))
}

async fn retry(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    queue_on(db, id).await?;
    let before = require_generation(db, &place, id, true).await?;
    if is_studio(&before.state) {
        return Err(not_found().into());
    }
    if before.status != "failed" {
        return Ok(kept(&ctx, generation_out(&before, Some(ctx.now()))?));
    }
    if running_count(db, &place).await? >= MOST_RUNNING {
        return Err(invalid("id", &format!("{MOST_RUNNING} drafts are being written here already; retry this one when one of them is done.")).into());
    }
    let mut state = run_of(&before.state)?;
    state.claim = None;
    state.tries = None;
    state.failed_page = None;
    state.may_publish = Some(ctx.services.may_do(MODULE, RoleAction::Publish).await?);
    if let Some(project_id) = state.project_id.clone()
        && load_project(db, &place, &project_id, &now_iso(&ctx), LoadOptions::default()).await?.is_none()
    {
        state.project_id = None;
        state.saved = Some(Vec::new());
        state.pending = Some(Vec::new());
        state.theirs = Some(Vec::new());
    }
    let row = save(&ctx, &place, &before, "running", &value_of(&state), None).await?;
    plan_step(db, &row.id, ctx.now(), ctx.now()).await?;
    generation_out(&row, Some(ctx.now()))
}

async fn discard(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = input.get("id").and_then(Value::as_str).unwrap_or("");
    queue_on(db, id).await?;
    let before = require_generation(db, &place, id, true).await?;
    if before.status != "running" && before.status != "failed" {
        return Ok(kept(&ctx, generation_out(&before, Some(ctx.now()))?));
    }
    if is_studio(&before.state) {
        ctx.tools().call(SETTLE, json!({ "turnId": studio_turn(&before.id), "charge": false })).await?;
    } else {
        settle_try(&ctx, &before.id, &run_of(&before.state)?).await?;
    }
    let row = save(&ctx, &place, &before, "discarded", &before.state, before.error.as_deref()).await?;
    cancel_events(db, &step_key(&row.id)).await?;
    generation_out(&row, Some(ctx.now()))
}

async fn editor_generation(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project_id = input.get("projectId").and_then(Value::as_str).unwrap_or("");
    require_project(db, &place, project_id, &now_iso(&ctx), LoadOptions::default()).await?;
    let row = one(
        db,
        &format!("{GENERATION} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND state->>'kind' IS DISTINCT FROM 'studio' ORDER BY created_at DESC LIMIT 1"),
        params![&place.sub_account_id, &place.account_id, project_id],
    )
    .await?;
    let generation = match row {
        Some(row) => generation_out(&generation_row(&row), Some(ctx.now()))?,
        None => Value::Null,
    };
    Ok(json!({ "generation": generation }))
}

fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", z::string())])
}

fn create() -> Permission {
    Permission { module: MODULE, action: RoleAction::Create }
}

fn view() -> Permission {
    Permission { module: MODULE, action: RoleAction::View }
}

fn id_input() -> Schema {
    z::object([("id", ID.clone())])
}

fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "sites.notification.describe",
            title: "Open a Site draft from a Notification",
            description: "For the Notifications mailer only. Resolve the saved page and version for the User who requested this draft, after checking current access.",
            input: z::object([("id", ID.clone()), ("userId", ID.clone()), ("title", z::string()), ("timeZone", z::string()), ("clock", z::string())]),
            output: z::object([("seen", z::boolean()), ("title", z::string()), ("rows", z::array(z::object([("label", z::string()), ("value", z::string())]))), ("page", z::string().nullable())]),
            action_class: ActionClass::Read,
            permission: view(),
            principals: vec![PrincipalKind::System],
            examples: vec![json!({"id": EXAMPLE_ID,"userId":EXAMPLE_ID,"title":"Draft ready","timeZone":"UTC","clock":"24h"})],
            handler: handler(describe),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.generate",
            title: "Draft a project with AI",
            asked_as: vec!["make a website with AI", "draft a website", "generate a website", "write my website", "AI website builder", "make a one-page website", "build me a website from a description"],
            description: "Drafts a whole project with AI from a description or notes (prompt). Call it with confirm: true to draft; without confirm it only answers the most it can cost and makes nothing. It plans an outline of `pages` pages (a funnel 2, anything else 4, unless given), each with its kind (an opt-in, sales, webinar, booking or thank-you step; a home, services, about or contact page), makes the project at once with every page listed, then writes each page as conversion sections (a hero with one call to action, features, steps, an FAQ, a closing call to action, and proof, pricing or a guarantee only where the description gives them) in the Brand's colours and fonts and reviews it, saving each into the project as it is made. A page that asks for sign-ups holds a real form mapped to the Contact (a funnel's form goes on to its next step), a booking page frames the booking page of the Calendar whose name fits the description, and up to 4 pictures are made with AI and kept in the media library. With confirm it answers the project when the run is done within the request; a longer run, or one asked with background (answered as soon as the project is made, after the outline), answers its generation as running and goes on in the background (sites.generations.get shows each page's progress; its User is told when it is done or stopped), at most 3 at once in a Sub-account. Only what is delivered is charged: its AI text once a try, when the draft is done or when it stops or is discarded having written something (what it wrote stays saved in the project), and each picture as it is made. A run that stops keeps the project and every page it wrote, and sites.generations.retry goes on from where it stopped. It never publishes.",
            input: z::object([
                ("type", z::enumeration(&GENERATED_TYPES)),
                ("prompt", z::string().trim().min(1).max(10_000.0)),
                ("pages", z::number().int().min(1.0).max(20.0).optional()),
                ("calendarId", ID.clone().optional()),
                ("confirm", z::boolean().optional()),
                ("background", z::boolean().optional()),
            ]),
            output: z::object([("cost", money()), ("project", project().nullable()), ("generation", generation_schema().nullable()), ("reservationId", ID.clone().nullable())]),
            tables: vec!["sites_projects", "sites_versions", "sites_forms", "sites_generations", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            permission: create(),
            includes: vec!["brands.theme.get", DRAFT, "calendars.list", "sites.forms.create", "sites.forms.update", FINISH_TOOL, SETTLE, ACCOUNT_PLAN_LIMIT],
            spends: Some(Spends { estimate: Arc::new(generate_estimate), reserve: None, when_refused: None, named: None }),
            examples: vec![json!({ "type": "website", "prompt": "A 4-page website for a plumbing business in Lyon", "pages": 4 })],
            handler: handler(generate),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: FINISH_TOOL,
            title: "Deliver a project drafted with AI",
            description: "Only as part of drafting a project with AI: once every page is written, reviewed and saved and its pictures made, charges the draft's AI text once (ai.turns.settle), marks the draft done with what is left for the person (pictures not made, placeholders to fill) and, for a run in the background, tells its User. It asks no AI and makes nothing.",
            input: z::object([("id", ID.clone()), ("background", z::boolean())]),
            output: z::object([("projectId", ID.clone())]),
            tables: vec!["sites_generations", "sites_projects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The draft goes to the trash with sites.projects.delete; what its AI text cost stays charged."),
            permission: create(),
            nested_in: Some(vec!["sites.projects.generate", STEP_TOOL]),
            includes: vec![SETTLE],
            examples: vec![json!({ "id": EXAMPLE_ID, "background": true })],
            handler: handler(finish),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: PICTURE_TOOL,
            title: "Make a picture for a project drafted with AI",
            description: "Only as part of drafting a project with AI in the background: makes one picture a drafted page asks for through ai.media.generate as the Sub-account, kept in the media library, keeps its address on the run and answers it, and the step puts it on its page. Kept only while the run is still that step's (token, its claim): for a step taken over, or whose run ended, the call fails, so the picture is neither kept nor charged. Called from the step's work outside its transaction, so the draft waits on nothing while the picture is made.",
            input: z::object([
                ("id", ID.clone()),
                ("key", z::string().min(1).max(200.0)),
                ("token", z::string().min(1).max(200.0)),
                ("prompt", z::string().trim().min(1).max(4_000.0)),
                ("name", z::string().trim().min(1).max(255.0)),
            ]),
            output: z::object([("url", z::string())]),
            tables: vec!["ai_calls", "media_files", "media_file_versions", "sites_generations"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The picture stays in the media library and what it cost stays charged; delete the file to remove it."),
            principals: vec![PrincipalKind::System],
            permission: create(),
            nested_in: Some(vec![STEP_TOOL]),
            platform_calls: vec![MEDIA],
            examples: vec![json!({ "id": EXAMPLE_ID, "key": "picture-1-home:0", "token": EXAMPLE_ID, "prompt": "A plumber fixing a kitchen sink, in natural light.", "name": "Home.png" })],
            handler: handler(picture),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: ANSWER_TOOL,
            title: "Keep what a step of a project drafted with AI got",
            description: "Only as part of drafting a project with AI in the background: keeps a model's answer on the run as soon as the step's work outside its transaction has it, so a step that dies before taking it in leaves it for its rescue, which takes it in rather than asking the AI again. Kept only while the run is still that step's (token, its claim): a step taken over, or whose run ended, keeps nothing. Bookkeeping of the run: no change of the draft's.",
            input: z::object([("id", ID.clone()), ("key", z::string().min(1).max(200.0)), ("token", z::string().min(1).max(200.0)), ("answer", z::string().max(2_000_000.0)), ("cost", money().nullable().optional())]),
            output: z::object([("kept", z::boolean())]),
            tables: vec!["sites_generations"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Bookkeeping of a run being drafted: its next step takes it in or lets it go."),
            principals: vec![PrincipalKind::System],
            permission: create(),
            nested_in: Some(vec![STEP_TOOL]),
            examples: vec![json!({ "id": EXAMPLE_ID, "key": "unit-1-draft-0-1", "token": EXAMPLE_ID, "answer": "{\"title\":\"Home\",\"sections\":[]}" })],
            handler: handler(answer),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: STEP_TOOL,
            title: "Go on drafting a project with AI",
            description: "The platform's own job: goes on with a project being drafted with AI that outlasted its request, one unit a step (the project set up, the next page written or reviewed and saved into it, a picture, then the finish that charges its text), saving after each and planning the next, until it is delivered, stops (keeping what it made and charging the text it kept, for a retry) or is discarded. A model call that fails is asked again later; its User is told when it is done or stopped.",
            input: due_event(),
            output: z::object([("generation", generation_schema().nullable()), ("skipped", z::string().nullable())]),
            tables: vec!["sites_generations", "sites_projects", "sites_versions", "sites_forms", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The draft it made goes to the trash with sites.projects.delete; its pictures stay in the media library."),
            principals: vec![PrincipalKind::System],
            permission: create(),
            platform_calls: vec!["calendars.list", "sites.forms.create", "sites.forms.update", FINISH_TOOL, SETTLE, STUDIO_RUN, ACCOUNT_PLAN_LIMIT],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": STEP_DUE, "recordKind": GENERATION_KIND, "recordId": EXAMPLE_ID, "data": { "generationId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2026-11-15T09:00:00.000Z" })],
            handler: handler(step),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.generations.get",
            title: "Read a project being drafted with AI",
            description: "How far a project being drafted with AI got: running, done, failed (why, and what it kept; a retry goes on from there) or discarded; its project once made, the steps done of those it will take, what it is doing now, and each page's state.",
            input: id_input(),
            output: generation_schema(),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.generations.list",
            title: "List projects being drafted with AI",
            description: "The projects being drafted with AI here that are running or stopped, and those done in the last day, newest first. An AI studio ask going on in the editor is not one: read it with sites.studio.runs.get.",
            input: z::object::<[(&str, Schema); 0]>([]),
            output: z::object([("generations", z::array(generation_schema()))]),
            action_class: ActionClass::Read,
            permission: view(),
            examples: vec![json!({})],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.generations.retry",
            title: "Retry drafting a project with AI",
            description: "Goes on with a project being drafted with AI that stopped (a failed one), in the background, from the first unit it had not finished: the pages it wrote stay as they are. The text it writes from here on is charged once, when it is delivered, stops or is discarded. A running one, a done one and a discarded one answer as they are.",
            input: id_input(),
            output: generation_schema(),
            tables: vec!["sites_generations", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Discard the draft being written with sites.generations.discard."),
            permission: create(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(retry),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.generations.discard",
            title: "Discard a project being drafted with AI",
            description: "Stops a project being drafted with AI (running or stopped) and lets it go: the project it made so far stays as it is, with the pages it wrote (delete it with sites.projects.delete), and the AI text it wrote since it was last charged is charged once (nothing when it wrote nothing). A done one is a project of its own.",
            input: id_input(),
            output: generation_schema(),
            tables: vec!["sites_generations", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Draft it again with sites.projects.generate."),
            permission: create(),
            includes: vec![SETTLE],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(discard),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: EDITOR_GENERATION,
            title: "Read how a project's AI draft is going",
            description: "The latest AI draft (sites.projects.generate) of this project, or null: running, done, failed or discarded, its steps done and what it is doing, and each page's state (waiting, writing, written, reviewing, done or failed), so the visual editor shows the pages filling in. The editor's token reads it on its project.",
            input: z::object([("projectId", ID.clone())]),
            output: z::object([("generation", generation_schema().nullable())]),
            action_class: ActionClass::Read,
            permission: view(),
            limited_object: project_of_input(),
            examples: vec![json!({ "projectId": EXAMPLE_ID })],
            handler: handler(editor_generation),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use madops_base::error::{ErrorCode, FieldProblem, ToolError};
use madops_base::json::stringify;
use madops_base::record::merge::{MergeSpot, merge_spot_at};
use madops_base::shared::wall_clock::is_local_date;
use madops_base::shared::{MergeGrammar, is_email, merge_field_uses, only_merge_field, replace_merge_fields};
use madops_base::z::{Issue, PathItem, js_trim};
use serde_json::{Map, Value, json};

use crate::catalogue::{OPTION_VALUES, SENDING_KINDS, choice_limit, step_branch_ids, trigger_refs, trigger_spec};
use crate::js::{Obj, is_object, number, string, text, type_of};
use crate::schemas::{DEFINITION, FORMAT, FORMATS_READ, SETTINGS, STEP_KINDS, STEP_SCHEMA, trigger};

pub fn invalid_fields(fields: Vec<FieldProblem>, message: Option<String>) -> ToolError {
    let message = message.unwrap_or_else(|| {
        if fields.len() == 1 {
            fields[0].message.clone()
        } else {
            fields.iter().map(|f| format!("{}: {}", f.path, f.message)).collect::<Vec<_>>().join(" ")
        }
    });
    ToolError::new(ErrorCode::InvalidInput, message).with_fields(fields)
}

pub fn path_text(item: &PathItem) -> String {
    match item {
        PathItem::Key(k) => k.clone(),
        PathItem::Index(i) => i.to_string(),
    }
}

pub fn issues_at(prefix: &str, issues: &[Issue]) -> Vec<FieldProblem> {
    issues
        .iter()
        .map(|issue| {
            let parts: Vec<String> = std::iter::once(prefix.to_owned()).chain(issue.path.iter().map(path_text)).filter(|p| !p.is_empty()).collect();
            FieldProblem::new(parts.join("."), issue.message.clone())
        })
        .collect()
}

#[derive(Default)]
pub struct ParseOptions<'a> {
    pub closed_tool: Option<&'a (dyn Fn(&str) -> Option<String> + Send + Sync)>,
    pub date_fields: Option<&'a (dyn Fn(&str) -> Option<BTreeSet<String>> + Send + Sync)>,
}

pub fn parse_definition(raw: &Value, prefix: &str, options: &ParseOptions) -> Result<Value, ToolError> {
    let Some(raw) = raw.as_object() else {
        return Err(invalid_fields(vec![FieldProblem::new(prefix, "A Workflow definition is an object with triggers, steps and settings.")], None));
    };
    let mut problems: Vec<FieldProblem> = Vec::new();
    if let Some(format) = raw.get("format") {
        let known = format.as_f64().is_some_and(|f| FORMATS_READ.iter().any(|r| *r as f64 == f));
        if !known {
            problems.push(FieldProblem::new(
                format!("{prefix}.format"),
                format!(
                    "This definition uses format {}; this server reads format {}.",
                    text(Some(format)),
                    FORMATS_READ.iter().map(i64::to_string).collect::<Vec<_>>().join(", ")
                ),
            ));
            return Err(invalid_fields(problems, None));
        }
    }
    let triggers_in = raw.get("triggers").filter(|v| !v.is_null()).cloned().unwrap_or(json!([]));
    let steps_in = raw.get("steps").filter(|v| !v.is_null()).cloned().unwrap_or(json!([]));
    if !triggers_in.is_array() {
        problems.push(FieldProblem::new(format!("{prefix}.triggers"), "Triggers are a list."));
    }
    if !steps_in.is_array() {
        problems.push(FieldProblem::new(format!("{prefix}.steps"), "Steps are a list."));
    }
    let mut triggers: Vec<Value> = Vec::new();
    let mut steps: Vec<Value> = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    let trigger_schema = trigger();
    for (n, item) in triggers_in.as_array().cloned().unwrap_or_default().iter().enumerate() {
        let at = format!("{prefix}.triggers.{n}");
        let own = check_trigger(item, &at, options);
        if !own.is_empty() {
            problems.extend(own);
            continue;
        }
        match trigger_schema.parse(item) {
            Err(issues) => problems.extend(issues_at(&at, &issues)),
            Ok(parsed) => {
                let id = parsed.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                if ids.contains(&id) {
                    problems.push(FieldProblem::new(format!("{at}.id"), format!("The id {id} is used twice; each step and trigger needs its own.")));
                }
                ids.insert(id);
                triggers.push(parsed);
            }
        }
    }
    for (n, item) in steps_in.as_array().cloned().unwrap_or_default().iter().enumerate() {
        let at = format!("{prefix}.steps.{n}");
        let Some(obj) = item.as_object() else {
            problems.push(FieldProblem::new(at, "A step is an object with an id and a kind."));
            continue;
        };
        let kind = obj.get("kind");
        let known = kind.and_then(Value::as_str).filter(|k| STEP_KINDS.iter().any(|s| s == k));
        let Some(kind) = known else {
            let message = if kind.is_none() { "The step has no kind.".to_owned() } else { format!("There is no step kind \"{}\". The kinds are: {}.", text(kind), STEP_KINDS.join(", ")) };
            problems.push(FieldProblem::new(format!("{at}.kind"), message));
            continue;
        };
        let own = check_step(obj, kind, &at, options);
        if !own.is_empty() {
            problems.extend(own);
            continue;
        }
        match STEP_SCHEMA.get(kind).map(|s| s.parse(item)) {
            Some(Err(issues)) => problems.extend(issues_at(&at, &issues)),
            Some(Ok(step)) => {
                let id = step.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                if ids.contains(&id) {
                    problems.push(FieldProblem::new(format!("{at}.id"), format!("The id {id} is used twice; each step and trigger needs its own.")));
                }
                ids.insert(id);
                steps.push(step);
            }
            None => {}
        }
    }
    let settings_in = raw.get("settings").filter(|v| !v.is_null()).cloned().unwrap_or(json!({}));
    let settings = SETTINGS.parse(&settings_in);
    if let Err(issues) = &settings {
        problems.extend(issues_at(&format!("{prefix}.settings"), issues));
    }
    if !problems.is_empty() {
        return Err(invalid_fields(problems, None));
    }
    let settings = settings.unwrap_or_else(|_| json!({}));
    DEFINITION
        .parse(&json!({ "format": FORMAT, "triggers": triggers, "steps": steps, "settings": settings }))
        .map_err(|issues| invalid_fields(issues_at(prefix, &issues), None))
}

fn opt_words(name: &str) -> String {
    let stripped = name.strip_suffix("Id").unwrap_or(name);
    let mut spaced = String::new();
    let chars: Vec<char> = stripped.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        spaced.push(*c);
        if c.is_ascii_lowercase() && chars.get(i + 1).is_some_and(char::is_ascii_uppercase) {
            spaced.push(' ');
        }
    }
    spaced.to_lowercase()
}

fn trigger_option_number_name(name: &str) -> bool {
    ["Minutes", "Seconds", "Days", "days", "minScore", "afterMinutes"].iter().any(|s| name.ends_with(s))
}

fn check_trigger(item: &Value, at: &str, options: &ParseOptions) -> Vec<FieldProblem> {
    let Some(obj) = item.as_object() else { return vec![FieldProblem::new(at, "A trigger is an object with an id and a kind.")] };
    let kind = obj.get("kind");
    let Some(spec) = kind.and_then(Value::as_str).and_then(trigger_spec) else {
        return vec![FieldProblem::new(format!("{at}.kind"), format!("There is no trigger \"{}\". workflows.triggers.list lists the triggers.", string(kind)))];
    };
    let mut out: Vec<FieldProblem> = Vec::new();
    let empty = Map::new();
    let opts = obj.get("options").and_then(Value::as_object).unwrap_or(&empty);
    let opt = |out: &mut Vec<FieldProblem>, name: &str, message: String| out.push(FieldProblem::new(format!("{at}.options.{name}"), message));
    for option in &spec.options {
        if option.required && !opts.contains_key(option.name) && !(spec.kind == "schedule" && option.name == "days") {
            if ["mapping", "keep", "mayAddContacts", "requireSignature"].contains(&option.name) {
                continue;
            }
            opt(&mut out, option.name, format!("Set {} for this trigger.", opt_words(option.name)));
        }
    }
    for option in &spec.options {
        let Some(allowed) = OPTION_VALUES.get(option.type_) else { continue };
        let value = opts.get(option.name);
        if let Some(value) = value.filter(|v| !v.is_null()) {
            if !value.as_str().is_some_and(|s| allowed.contains(&s)) {
                opt(&mut out, option.name, format!("The {} trigger's {} filter is one of {}, not {}.", spec.kind, option.name, allowed.join(", "), stringify(value)));
            }
        }
    }
    for (name, value) in opts {
        if trigger_option_number_name(name) && name != "offsetDays" && name != "offsetMinutes" && value.as_f64().is_some_and(|n| n < 0.0) {
            opt(&mut out, name, format!("{name} cannot be negative."));
        }
    }
    if let Some(m) = opts.get("match").and_then(Value::as_object) {
        if !m.get("phrase").and_then(Value::as_str).is_some_and(|p| !js_trim(p).is_empty()) {
            opt(&mut out, "match.phrase", "The phrase to match is empty; give a word or phrase.".to_owned());
        }
    }
    if spec.kind == "schedule" {
        let every = opts.get("every");
        if !["once", "daily", "weekly", "monthly"].contains(&string(every).as_str()) {
            opt(&mut out, "every", "A schedule runs once, daily, weekly or monthly.".to_owned());
        }
        if every.and_then(Value::as_str) == Some("weekly") && !opts.get("days").and_then(Value::as_array).is_some_and(|d| !d.is_empty()) {
            opt(&mut out, "days", "A weekly schedule needs at least one day.".to_owned());
        }
        if let Some(date) = opts.get("date").filter(|v| !v.is_null()) {
            if !date.as_str().is_some_and(is_local_date) {
                opt(&mut out, "date", "The day it runs is a date, written 2026-12-01.".to_owned());
            }
        }
    }
    if spec.kind == "record.date" {
        if let (Some(field), Some(date_fields)) = (opts.get("field").and_then(Value::as_str), options.date_fields) {
            if let Some(dates) = date_fields("contact") {
                if !dates.contains(field) {
                    opt(&mut out, "field", format!("{field} is not a date field; a date trigger needs a date field."));
                }
            }
        }
    }
    if spec.kind == "engagement-score.changed" {
        let threshold = opts.get("threshold");
        let given = threshold.is_some_and(|t| !t.is_null() && t.as_str() != Some(""));
        if given && !threshold.and_then(Value::as_f64).is_some_and(f64::is_finite) {
            opt(&mut out, "threshold", "The threshold is a number of points, such as 50.".to_owned());
        }
        if opts.get("crosses").is_some_and(|c| !c.is_null()) && !given {
            opt(&mut out, "threshold", "Set the score it crosses (threshold), such as 50.".to_owned());
        }
    }
    if spec.kind == "website.event" {
        if let Some(event) = opts.get("event") {
            let ok = event.as_str().is_some_and(|e| !js_trim(e).is_empty() && e.encode_utf16().count() <= 100);
            if !ok {
                opt(&mut out, "event", "The event is its name as the website's code tracks it, 1 to 100 characters, such as Pricing viewed.".to_owned());
            }
        }
        if let Some(url) = opts.get("url").filter(|v| !v.is_null()) {
            if !url.as_str().is_some_and(|u| u.encode_utf16().count() <= 2000) {
                opt(&mut out, "url", "The page is a part of its address, such as /pricing or shop.example.com/pricing.".to_owned());
            }
        }
        if let Some(unverified) = opts.get("includeUnverified").filter(|v| !v.is_null()) {
            if !unverified.is_boolean() {
                opt(&mut out, "includeUnverified", "includeUnverified is true or false.".to_owned());
            }
        }
    }
    if spec.kind == "task.due" && opts.get("offsetMinutes").is_some_and(|v| !v.is_number()) {
        opt(&mut out, "offsetMinutes", "offsetMinutes is a number of minutes.".to_owned());
    }
    if spec.kind == "product-review.submitted" {
        for name in ["minRating", "maxRating"] {
            if let Some(value) = opts.get(name).filter(|v| !v.is_null()) {
                let ok = value.as_f64().is_some_and(|n| n.fract() == 0.0 && (1.0..=5.0).contains(&n));
                if !ok {
                    opt(&mut out, name, format!("{name} is a number of stars from 1 to 5."));
                }
            }
        }
        if let (Some(low), Some(high)) = (opts.get("minRating").and_then(Value::as_f64), opts.get("maxRating").and_then(Value::as_f64)) {
            if low > high {
                opt(&mut out, "maxRating", "The highest rating is below the lowest; no review would start the workflow.".to_owned());
            }
        }
    }
    if let Some(filter) = obj.get("filter").filter(|v| !v.is_null()) {
        let facts: HashMap<&str, &str> = spec.facts.iter().map(|f| (f.name, f.type_)).collect();
        for condition in conditions(filter) {
            let field = condition.field.strip_prefix("trigger.").unwrap_or(&condition.field);
            let type_ = facts.get(field).copied();
            if matches!(type_, Some("number") | Some("money"))
                && ["more_than", "less_than", "is", "is_not"].contains(&condition.op.as_str())
                && condition.value.is_some()
                && !number(condition.value.as_ref()).is_finite()
            {
                out.push(FieldProblem::new(format!("{at}.filter"), format!("{} is a number, so \"{}\" cannot be compared with it.", condition.field, text(condition.value.as_ref()))));
            }
        }
    }
    out
}

pub fn branch_id_problem(kind: &str, branches: Option<&Value>) -> Option<String> {
    let ids = step_branch_ids(kind)?;
    let branches = branches?.as_array()?;
    let unknown: Vec<String> = branches.iter().filter_map(|b| b.get("id").and_then(Value::as_str).filter(|id| !ids.contains(id)).map(str::to_owned)).collect();
    if unknown.is_empty() {
        return None;
    }
    Some(format!(
        "A {kind} step goes on by the branch whose id is one of {}; {} {} never taken.",
        ids.join(", "),
        unknown.iter().map(|id| format!("\"{id}\"")).collect::<Vec<_>>().join(", "),
        if unknown.len() == 1 { "is" } else { "are" }
    ))
}

const MOST_PREVIEW_TEXT: usize = 500;
const MOST_OPPORTUNITY_TEXT: usize = 300;

fn len16(s: &str) -> usize {
    s.encode_utf16().count()
}

fn not_an_address(entry: &str) -> Option<String> {
    if entry.contains("{{") {
        return None;
    }
    for part in entry.split(',') {
        let address = js_trim(part);
        if !address.is_empty() && !is_email(address) {
            return Some(address.to_owned());
        }
    }
    if js_trim(entry).is_empty() { Some(entry.to_owned()) } else { None }
}

pub fn problem(step_id: Option<&str>, trigger_id: Option<&str>, path: impl Into<String>, message: impl Into<String>) -> Value {
    json!({ "stepId": step_id, "triggerId": trigger_id, "path": path.into(), "message": message.into() })
}

fn ss<'a>(step: &'a Value, key: &str) -> Option<&'a str> {
    step.get(key).and_then(Value::as_str)
}
fn arr_len(step: &Value, key: &str) -> usize {
    step.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}
fn step_id(step: &Value) -> &str {
    ss(step, "id").unwrap_or("")
}
fn kind_of(step: &Value) -> &str {
    ss(step, "kind").unwrap_or("")
}
fn disabled(step: &Value) -> bool {
    step.get("disabled") == Some(&Value::Bool(true))
}

fn copy_problems(step: &Value, at: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let id = step_id(step);
    let channel = ss(step, "channel").unwrap_or("");
    let preview = ss(step, "previewText").unwrap_or("");
    if channel != "email" {
        if arr_len(step, "cc") > 0 || arr_len(step, "bcc") > 0 || !js_trim(preview).is_empty() {
            let by = if channel == "sms" { "an SMS".to_owned() } else { format!("by {channel}") };
            out.push(problem(Some(id), None, at, format!("Only an email has Cc, Bcc and preview text; this step sends {by}.")));
        }
        return out;
    }
    for field in ["cc", "bcc"] {
        let word = if field == "cc" { "Cc" } else { "Bcc" };
        for (i, entry) in step.get(field).and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
            let entry = entry.as_str().unwrap_or("");
            if let Some(wrong) = not_an_address(entry) {
                let message = if js_trim(&wrong).is_empty() { format!("{word} has an empty address; remove it.") } else { format!("\"{wrong}\" is not an email address; fix it or remove it from {word}.") };
                out.push(problem(Some(id), None, format!("{at}.{field}.{i}"), message));
            }
        }
    }
    if !js_trim(preview).is_empty() && !ss(step, "emailTemplateId").is_some_and(|t| !t.is_empty()) {
        out.push(problem(Some(id), None, format!("{at}.previewText"), "Preview text goes with an email template; choose a template or clear the preview text."));
    }
    if len16(preview) > MOST_PREVIEW_TEXT {
        out.push(problem(Some(id), None, format!("{at}.previewText"), format!("Preview text is at most {MOST_PREVIEW_TEXT} characters; this has {}.", len16(preview))));
    }
    out
}

fn check_step(item: &Obj, kind: &str, at: &str, options: &ParseOptions) -> Vec<FieldProblem> {
    let mut out: Vec<FieldProblem> = Vec::new();
    let say = |out: &mut Vec<FieldProblem>, path: &str, message: String| out.push(FieldProblem::new(if path.is_empty() { at.to_owned() } else { format!("{at}.{path}") }, message));
    if let Some(branches) = branch_id_problem(kind, item.get("branches")) {
        say(&mut out, "branches", branches);
    }
    if kind == "tags" {
        if let Some(tags) = item.get("tags").and_then(Value::as_array) {
            for (i, tag) in tags.iter().enumerate() {
                if tag.as_str().is_some_and(|t| js_trim(t).is_empty()) {
                    say(&mut out, &format!("tags.{i}"), "A tag needs a name; this one is only spaces.".to_owned());
                }
            }
        }
    }
    if kind == "note" && item.get("body").and_then(Value::as_str).is_some_and(|b| js_trim(b).is_empty()) {
        say(&mut out, "body", "The note is empty; a note step needs text.".to_owned());
    }
    if kind == "wait" && item.get("for").and_then(|f| f.get("amount")).and_then(Value::as_f64).is_some_and(|a| a < 0.0) && is_object(item.get("for")) {
        say(&mut out, "for.amount", "A wait cannot be negative.".to_owned());
    }
    if kind == "wait" {
        if let Some(window) = item.get("advanceWindow").and_then(Value::as_object) {
            if let (Some(opens), Some(closes)) = (window.get("opens").and_then(Value::as_str), window.get("closes").and_then(Value::as_str)) {
                if madops_base::json::js_cmp(closes, opens) != std::cmp::Ordering::Greater {
                    say(&mut out, "advanceWindow.closes", "The window closes after it opens, on the same day.".to_owned());
                }
            }
        }
        if let Some(recurring) = item.get("until").and_then(Value::as_object).and_then(|u| u.get("recurring")).and_then(Value::as_object) {
            if recurring.get("every").and_then(Value::as_str) == Some("week") && !recurring.get("days").is_some_and(Value::is_array) {
                say(&mut out, "until.recurring.days", "A weekly window needs its days, such as [\"tue\"].".to_owned());
            }
            if recurring.get("every").and_then(Value::as_str) == Some("month") && !recurring.get("dayOfMonth").is_some_and(Value::is_number) {
                say(&mut out, "until.recurring.dayOfMonth", "A monthly window needs its day of the month, such as 15.".to_owned());
            }
        }
    }
    if kind == "split" || kind == "ab-test" {
        if let Some(branches) = item.get("branches").and_then(Value::as_array) {
            let total: f64 = branches.iter().map(|b| b.get("percent").and_then(Value::as_f64).filter(|_| b.is_object()).unwrap_or(0.0)).sum();
            if total != 100.0 {
                say(&mut out, "branches", format!("The paths' percentages add up to {}, not 100.", madops_base::z::number_string(total)));
            }
        }
    }
    if kind == "router" {
        if let Some(branches) = item.get("branches").and_then(Value::as_array) {
            let mut seen: HashMap<String, String> = HashMap::new();
            for branch in branches {
                let Some(values) = branch.as_object().and_then(|b| b.get("values")).and_then(Value::as_array) else { continue };
                for value in values {
                    let key_of = string(Some(value)).to_lowercase();
                    if seen.contains_key(&key_of) {
                        say(&mut out, "branches", format!("Two branches match the value \"{}\"; each value may lead to one branch.", string(Some(value))));
                    }
                    seen.insert(key_of, string(branch.get("id")));
                }
            }
        }
    }
    if kind == "interactive" {
        if let Some(choices) = item.get("choices").and_then(Value::as_array) {
            let channel = string(item.get("channel"));
            let limit = choice_limit(&channel).unwrap_or(10);
            if choices.len() > limit {
                say(&mut out, "choices", format!("{channel} shows at most {limit} buttons; this step has {}.", choices.len()));
            }
        }
    }
    if kind == "tool" {
        if let (Some(tool), Some(closed)) = (item.get("tool").and_then(Value::as_str), options.closed_tool) {
            if let Some(why) = closed(tool).filter(|w| !w.is_empty()) {
                say(&mut out, "tool", why);
            }
        }
    }
    if kind == "code" {
        if let Some(source) = item.get("source").and_then(Value::as_str) {
            if let Some(why) = import_problem(source) {
                say(&mut out, "source", why);
            }
        }
    }
    if kind == "ai" {
        if let (Some(tools), Some(closed)) = (item.get("agent").and_then(Value::as_object).and_then(|a| a.get("tools")).and_then(Value::as_array), options.closed_tool) {
            for (i, tool) in tools.iter().enumerate() {
                if let Some(why) = tool.as_str().and_then(closed).filter(|w| !w.is_empty()) {
                    say(&mut out, &format!("agent.tools.{i}"), why);
                }
            }
        }
    }
    out
}

pub fn import_problem(source: &str) -> Option<String> {
    first_import(source).map(|from| format!("The code imports {from}. A code step is one script: it cannot load files, packages or code from addresses; use fetch to a listed host, or tools.call."))
}

struct Scan<'a> {
    chars: Vec<char>,
    at: usize,
    _source: &'a str,
}

impl Scan<'_> {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn skip_space(&mut self) -> bool {
        loop {
            match self.peek(0) {
                Some(c) if c.is_whitespace() || c == '\u{feff}' => self.at += 1,
                Some('/') if self.peek(1) == Some('/') => {
                    while let Some(c) = self.peek(0) {
                        if c == '\n' || c == '\r' || c == '\u{2028}' || c == '\u{2029}' {
                            break;
                        }
                        self.at += 1;
                    }
                }
                Some('/') if self.peek(1) == Some('*') => {
                    self.at += 2;
                    loop {
                        match self.peek(0) {
                            None => return false,
                            Some('*') if self.peek(1) == Some('/') => {
                                self.at += 2;
                                break;
                            }
                            _ => self.at += 1,
                        }
                    }
                }
                _ => return true,
            }
        }
    }

    fn string(&mut self, quote: char) -> Option<String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let c = self.peek(0)?;
            self.at += 1;
            if c == quote {
                return Some(out);
            }
            if c == '\n' {
                return None;
            }
            if c == '\\' {
                let e = self.peek(0)?;
                self.at += 1;
                match e {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    'b' => out.push('\u{8}'),
                    'f' => out.push('\u{c}'),
                    'v' => out.push('\u{b}'),
                    '0' => out.push('\0'),
                    '\n' => {}
                    'x' => {
                        let hex: String = (0..2).filter_map(|i| self.peek(i)).collect();
                        self.at += 2;
                        out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                    }
                    'u' => {
                        if self.peek(0) == Some('{') {
                            let end = self.chars[self.at..].iter().position(|c| *c == '}')?;
                            let hex: String = self.chars[self.at + 1..self.at + end].iter().collect();
                            self.at += end + 1;
                            out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                        } else {
                            let hex: String = (0..4).filter_map(|i| self.peek(i)).collect();
                            self.at += 4;
                            out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?).unwrap_or('\u{fffd}'));
                        }
                    }
                    other => out.push(other),
                }
            } else {
                out.push(c);
            }
        }
    }

    fn template(&mut self) -> bool {
        self.at += 1;
        loop {
            match self.peek(0) {
                None => return false,
                Some('\\') => self.at += 2,
                Some('`') => {
                    self.at += 1;
                    return true;
                }
                Some('$') if self.peek(1) == Some('{') => {
                    self.at += 2;
                    if !self.block('}') {
                        return false;
                    }
                }
                _ => self.at += 1,
            }
        }
    }

    fn block(&mut self, close: char) -> bool {
        let mut regex_ok = true;
        loop {
            if !self.skip_space() {
                return false;
            }
            let Some(c) = self.peek(0) else { return false };
            if c == close {
                self.at += 1;
                return true;
            }
            if !self.token(&mut regex_ok) {
                return false;
            }
        }
    }

    fn regex(&mut self) -> bool {
        self.at += 1;
        let mut class = false;
        loop {
            match self.peek(0) {
                None | Some('\n') => return false,
                Some('\\') => self.at += 2,
                Some('[') => {
                    class = true;
                    self.at += 1;
                }
                Some(']') => {
                    class = false;
                    self.at += 1;
                }
                Some('/') if !class => {
                    self.at += 1;
                    while self.peek(0).is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$') {
                        self.at += 1;
                    }
                    return true;
                }
                _ => self.at += 1,
            }
        }
    }

    fn word(&mut self) -> String {
        let start = self.at;
        while self.peek(0).is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '\\') {
            self.at += 1;
        }
        self.chars[start..self.at].iter().collect()
    }

    fn token(&mut self, regex_ok: &mut bool) -> bool {
        let Some(c) = self.peek(0) else { return false };
        match c {
            '\'' | '"' => {
                if self.string(c).is_none() {
                    return false;
                }
                *regex_ok = false;
            }
            '`' => {
                if !self.template() {
                    return false;
                }
                *regex_ok = false;
            }
            '{' => {
                self.at += 1;
                if !self.block('}') {
                    return false;
                }
                *regex_ok = true;
            }
            '(' => {
                self.at += 1;
                if !self.block(')') {
                    return false;
                }
                *regex_ok = false;
            }
            '[' => {
                self.at += 1;
                if !self.block(']') {
                    return false;
                }
                *regex_ok = false;
            }
            '}' | ')' | ']' => return false,
            '/' if *regex_ok => {
                if !self.regex() {
                    return false;
                }
                *regex_ok = false;
            }
            c if c.is_alphanumeric() || c == '_' || c == '$' || c == '\\' => {
                let word = self.word();
                *regex_ok = matches!(word.as_str(), "return" | "typeof" | "instanceof" | "in" | "of" | "new" | "delete" | "void" | "throw" | "case" | "do" | "else" | "yield" | "await");
            }
            c if c.is_ascii_digit() || c == '.' => {
                self.at += 1;
                *regex_ok = false;
            }
            _ => {
                self.at += 1;
                *regex_ok = true;
            }
        }
        true
    }
}

fn first_import(source: &str) -> Option<String> {
    let mut scan = Scan { chars: source.chars().collect(), at: 0, _source: source };
    let mut regex_ok = true;
    let mut found: Option<String> = None;
    loop {
        if !scan.skip_space() {
            return None;
        }
        let Some(c) = scan.peek(0) else { break };
        if c.is_alphabetic() && found.is_none() && regex_ok {
            let start = scan.at;
            let word = scan.word();
            if word == "import" {
                let save = scan.at;
                if !scan.skip_space() {
                    return None;
                }
                let next = scan.peek(0);
                if next != Some('(') && next != Some('.') {
                    found = Some(import_source(&mut scan)?);
                    regex_ok = true;
                    continue;
                }
                scan.at = save;
            }
            scan.at = start;
        }
        if c == '}' || c == ')' || c == ']' {
            return None;
        }
        if !scan.token(&mut regex_ok) {
            return None;
        }
        if c == ';' || c == '}' {
            regex_ok = true;
        }
    }
    found
}

fn import_source(scan: &mut Scan) -> Option<String> {
    loop {
        if !scan.skip_space() {
            return None;
        }
        let c = scan.peek(0)?;
        if c == '\'' || c == '"' {
            return scan.string(c);
        }
        if c == '{' {
            scan.at += 1;
            if !scan.block('}') {
                return None;
            }
            continue;
        }
        if c == ';' {
            return None;
        }
        if c.is_alphanumeric() || c == '_' || c == '$' || c == '*' || c == ',' {
            if c == '*' || c == ',' {
                scan.at += 1;
            } else {
                scan.word();
            }
            continue;
        }
        return None;
    }
}

#[derive(Clone, Debug)]
pub struct FlatCondition {
    pub field: String,
    pub op: String,
    pub value: Option<Value>,
}

pub fn conditions(filter: &Value) -> Vec<FlatCondition> {
    let Some(obj) = filter.as_object() else { return Vec::new() };
    if let Some(all) = obj.get("all").and_then(Value::as_array) {
        return all.iter().flat_map(conditions).collect();
    }
    if let Some(any) = obj.get("any").and_then(Value::as_array) {
        return any.iter().flat_map(conditions).collect();
    }
    if let (Some(field), Some(op)) = (obj.get("field").and_then(Value::as_str), obj.get("op").and_then(Value::as_str)) {
        return vec![FlatCondition { field: field.to_owned(), op: op.to_owned(), value: obj.get("value").cloned() }];
    }
    Vec::new()
}

pub fn steps_of(definition: &Value) -> Vec<Value> {
    definition.get("steps").and_then(Value::as_array).cloned().unwrap_or_default()
}
pub fn triggers_of(definition: &Value) -> Vec<Value> {
    definition.get("triggers").and_then(Value::as_array).cloned().unwrap_or_default()
}

pub fn step_ids(definition: &Value) -> BTreeSet<String> {
    steps_of(definition).iter().map(|s| step_id(s).to_owned()).collect()
}

pub fn exits(step: &Value) -> Vec<Option<String>> {
    let mut out = Vec::new();
    if let Some(next) = step.get("next") {
        out.push(next.as_str().map(str::to_owned));
    }
    for branch in step.get("branches").and_then(Value::as_array).cloned().unwrap_or_default() {
        if let Some(next) = branch.get("next") {
            out.push(next.as_str().map(str::to_owned));
        }
    }
    match kind_of(step) {
        "goto" => out.push(ss(step, "target").map(str::to_owned)),
        "loop" => out.push(ss(step, "body").map(str::to_owned)),
        _ => {}
    }
    out
}

const TEXT_FIELDS: [&str; 9] = ["firstName", "lastName", "email", "phone", "city", "companyName", "source", "timeZone", "type"];

fn reaches(definition: &Value, from: &str, until: &dyn Fn(&Value) -> bool, stop: Option<&str>, blocked: Option<&dyn Fn(&Value) -> bool>) -> bool {
    let steps = steps_of(definition);
    let mut by_id: HashMap<String, &Value> = HashMap::new();
    for step in &steps {
        by_id.insert(step_id(step).to_owned(), step);
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::from([from.to_owned()]);
    while let Some(id) = queue.pop_front() {
        if seen.contains(&id) || stop == Some(id.as_str()) {
            continue;
        }
        seen.insert(id.clone());
        let Some(step) = by_id.get(&id) else { continue };
        if until(step) {
            return true;
        }
        if blocked.is_some_and(|b| b(step)) {
            continue;
        }
        for next in exits(step).into_iter().flatten() {
            if !next.is_empty() {
                queue.push_back(next);
            }
        }
    }
    false
}

const MOST_MEDIA_FILES: usize = 10;

pub fn pauses(step: &Value) -> bool {
    if disabled(step) {
        return false;
    }
    match kind_of(step) {
        "drip" => true,
        "wait" => {
            step.get("for").and_then(|f| f.get("amount")).and_then(Value::as_f64).is_some_and(|a| a > 0.0) || step.get("until").is_some() || step.get("event").is_some() || step.get("conditions").is_some()
        }
        "interactive" | "approval" => true,
        _ => false,
    }
}

fn starts(definition: &Value) -> Vec<String> {
    let mut out: Vec<String> = triggers_of(definition).iter().filter_map(|t| t.get("start").and_then(Value::as_str).map(str::to_owned)).collect();
    if let Some(first) = steps_of(definition).first() {
        out.push(step_id(first).to_owned());
    }
    let mut seen = HashSet::new();
    out.retain(|s| seen.insert(s.clone()));
    out
}

pub struct Add {
    pub step_id: String,
    pub workflow_id: String,
}

pub fn adds_without_pause(definition: &Value) -> Vec<Add> {
    let mut out = Vec::new();
    for step in steps_of(definition) {
        if disabled(&step) || kind_of(&step) != "workflow" || ss(&step, "action") != Some("add") {
            continue;
        }
        let id = step_id(&step).to_owned();
        let target = id.clone();
        if !starts(definition).iter().any(|start| reaches(definition, start, &|s| step_id(s) == target, None, Some(&pauses))) {
            continue;
        }
        for workflow_id in crate::js::strings(step.get("workflowIds")) {
            out.push(Add { step_id: id.clone(), workflow_id });
        }
    }
    out
}

pub struct ProblemContext<'a> {
    pub workflow_id: &'a str,
    pub bindings: &'a [Value],
    pub rollback: Option<bool>,
}

pub fn draft_problems(definition: &Value, context: &ProblemContext) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let ids = step_ids(definition);
    for binding in context.bindings {
        if binding.get("value") == Some(&Value::Null) {
            out.push(problem(
                binding.get("stepId").and_then(Value::as_str),
                binding.get("triggerId").and_then(Value::as_str),
                format!("bindings.{}", string(binding.get("key"))),
                format!("Choose {} for this Sub-account before publishing.", string(binding.get("label"))),
            ));
        }
    }
    let triggers = triggers_of(definition);
    for trigger in &triggers {
        let tid = ss(trigger, "id").unwrap_or("");
        if let Some(start) = trigger.get("start").and_then(Value::as_str) {
            if !ids.contains(start) {
                out.push(problem(None, Some(tid), format!("definition.triggers.{tid}.start"), format!("The trigger starts at step {start}, which is not in the workflow.")));
            }
        }
        let options = trigger.get("options");
        let day = options.and_then(|o| o.get("date"));
        if ss(trigger, "kind") == Some("schedule")
            && options.and_then(|o| o.get("every")).and_then(Value::as_str) == Some("once")
            && !day.and_then(Value::as_str).is_some_and(is_local_date)
            && context.rollback != Some(true)
        {
            out.push(problem(None, Some(tid), format!("definition.triggers.{tid}.options.date"), "Choose the day this schedule runs once."));
        }
    }
    let kinds: Vec<&str> = triggers.iter().map(|t| ss(t, "kind").unwrap_or("")).collect();
    let no_record_only = !kinds.is_empty() && kinds.iter().all(|k| trigger_spec(k).is_some_and(|s| s.no_record));
    let has_comment = kinds.contains(&"social-comment.received");
    let has_post = !kinds.is_empty() && kinds.iter().all(|k| k.starts_with("social-post."));
    for step in steps_of(definition) {
        let id = step_id(&step).to_owned();
        let at = format!("definition.steps.{id}");
        for next in exits(&step).into_iter().flatten() {
            if !ids.contains(&next) {
                out.push(problem(Some(&id), None, format!("{at}.next"), format!("The step leads to step {next}, which is not in the workflow.")));
            }
        }
        if disabled(&step) {
            continue;
        }
        let kind = kind_of(&step).to_owned();
        if kind == "send" {
            let media = arr_len(&step, "mediaFileIds");
            if media > MOST_MEDIA_FILES {
                out.push(problem(Some(&id), None, format!("{at}.mediaFileIds"), format!("A message carries at most {MOST_MEDIA_FILES} files from the Media library; remove some.")));
            }
            let channel = ss(&step, "channel").unwrap_or("");
            let body_blank = js_trim(ss(&step, "body").unwrap_or("")).is_empty();
            let has = |k: &str| ss(&step, k).is_some_and(|v| !v.is_empty());
            if channel == "email" {
                if !has("emailTemplateId") && body_blank {
                    out.push(problem(Some(&id), None, format!("{at}.body"), "An email step needs a template or a message; choose a template or write the email."));
                }
            } else if channel == "whatsapp" {
                if !has("templateId") && body_blank && media == 0 {
                    out.push(problem(Some(&id), None, format!("{at}.body"), "A WhatsApp step needs a message or an approved template."));
                }
            } else if body_blank && !has("templateId") && media == 0 {
                let name = if channel == "sms" { "SMS" } else { channel };
                out.push(problem(Some(&id), None, format!("{at}.body"), format!("The {name} step has no message; write the text to send.")));
            }
            out.extend(copy_problems(&step, &at));
        }
        if kind == "opportunity" && ss(&step, "action") != Some("remove") {
            for (field, words) in [("opportunityName", "An Opportunity's name"), ("source", "An Opportunity's source")] {
                let typed = js_trim(ss(&step, field).unwrap_or("")).to_owned();
                if merge_fields(&Value::String(typed.clone())).is_empty() && len16(&typed) > MOST_OPPORTUNITY_TEXT {
                    out.push(problem(Some(&id), None, format!("{at}.{field}"), format!("{words} is at most {MOST_OPPORTUNITY_TEXT} characters; this has {}.", len16(&typed))));
                }
            }
        }
        if SENDING_KINDS.contains(&kind.as_str()) && no_record_only && !step.get("address").is_some_and(madops_base::js::truthy) {
            out.push(problem(Some(&id), None, at.clone(), "This step sends to the enrolled Contact, but the trigger starts the workflow without a Record, so there is no one to send to."));
        }
        if kind == "tool" && acts_on_enrolled_opportunity(&step) && !opportunity_in_reach(definition, &id) {
            out.push(problem(
                Some(&id),
                None,
                format!("{at}.input"),
                "This step acts on the enrolled Record as an Opportunity, but no trigger of this workflow enrols an Opportunity and no Find opportunity step comes before it; start it from an Opportunity trigger, or add a Find opportunity step before it and use its id ({{steps.<its id>.id}}).",
            ));
        }
        if kind == "comment-reply" && !has_comment {
            out.push(problem(Some(&id), None, at.clone(), "A comment reply needs a comment trigger (social-comment.received) to reply to."));
        }
        if kind == "approval" && ss(&step, "about") == Some("post") && !has_post {
            out.push(problem(Some(&id), None, format!("{at}.about"), "An approval of a post needs a social post trigger (such as social-post.drafted) to hand it the post."));
        }
        if kind == "loop" {
            if let Some(over) = ss(&step, "over") {
                if let Some(field) = record_field_of(js_trim(over)) {
                    if field != "tags" && field != "followerIds" {
                        let name = if field == "city" { "City".to_owned() } else { field.clone() };
                        out.push(problem(
                            Some(&id),
                            None,
                            format!("{at}.over"),
                            format!("{name} holds one value, not a list, so the loop has nothing to go through; loop over a list field, a step's list output or tags."),
                        ));
                    }
                }
            }
        }
        if kind == "goto" {
            let target = ss(&step, "target").unwrap_or("").to_owned();
            let me = id.clone();
            if reaches(definition, &target, &|s| step_id(s) == me, None, Some(&pauses)) {
                out.push(problem(Some(&id), None, at.clone(), format!("This jump makes a loop with no wait in it, so it would run without pause; put a wait between step {target} and this jump.")));
            }
        } else if kind != "loop" && !pauses(&step) {
            let me = id.clone();
            let blocked = |s: &Value| pauses(s) || kind_of(s) == "loop" || kind_of(s) == "goto";
            let loops_back = exits(&step).into_iter().flatten().any(|n| reaches(definition, &n, &|s| step_id(s) == me, None, Some(&blocked)));
            if loops_back {
                out.push(problem(Some(&id), None, at.clone(), "This step leads back to itself with no wait in between, so it would run without pause; put a wait in that loop."));
            }
        }
        if let Some(untaken) = branch_id_problem(&kind, step.get("branches")) {
            out.push(problem(Some(&id), None, format!("{at}.branches"), untaken));
        }
        if kind == "if-else" {
            for branch in step.get("branches").and_then(Value::as_array).cloned().unwrap_or_default() {
                for c in branch.get("condition").map(conditions).unwrap_or_default() {
                    if TEXT_FIELDS.contains(&c.field.as_str()) {
                        if let Some(value) = c.value.as_ref().filter(|v| !v.is_string()) {
                            out.push(problem(
                                Some(&id),
                                None,
                                format!("{at}.branches"),
                                format!("{} is a text field, so it cannot be compared with the {} {}.", c.field, type_of(Some(value)), text(Some(value))),
                            ));
                        }
                    }
                }
            }
        }
    }
    for add in adds_without_pause(definition) {
        if add.workflow_id == context.workflow_id {
            out.push(problem(Some(&add.step_id), None, format!("definition.steps.{}", add.step_id), "This step adds Records to this same workflow; put a wait before it so it cannot loop without pause."));
        }
    }
    out
}

fn record_field_of(over: &str) -> Option<String> {
    let inner = over.strip_prefix("{{")?.strip_suffix("}}")?;
    let inner = inner.trim_matches(|c: char| c.is_whitespace());
    let field = inner.strip_prefix("record.")?;
    if !field.is_empty() && field.chars().all(|c| c.is_ascii_alphabetic()) { Some(field.to_owned()) } else { None }
}

const OPPORTUNITY_FIELDS: [&str; 6] = ["id", "ids", "recordId", "recordIds", "opportunityId", "opportunityIds"];

fn acts_on_enrolled_opportunity(step: &Value) -> bool {
    if !ss(step, "tool").unwrap_or("").starts_with("opportunities.") {
        return false;
    }
    step.get("input").and_then(Value::as_object).is_some_and(|input| input.iter().any(|(field, value)| OPPORTUNITY_FIELDS.contains(&field.as_str()) && merge_fields(value).iter().any(|f| f == "record.id")))
}

fn opportunity_in_reach(definition: &Value, step_id_: &str) -> bool {
    let triggers = triggers_of(definition);
    if triggers.is_empty() {
        return true;
    }
    if triggers.iter().any(|t| {
        ss(t, "kind").unwrap_or("").starts_with("opportunity.") || ["kind", "fromKind", "toKind"].iter().any(|o| t.get("options").and_then(|opts| opts.get(*o)).and_then(Value::as_str) == Some("opportunity"))
    }) {
        return true;
    }
    steps_of(definition).iter().any(|s| kind_of(s) == "find-opportunity" && !disabled(s) && reaches(definition, step_id(s), &|other| step_id(other) == step_id_, None, None))
}

pub fn refusal_path(p: &Value) -> String {
    let path = p.get("path").and_then(Value::as_str).unwrap_or("");
    path.strip_prefix("definition.").unwrap_or(path).to_owned()
}

#[derive(Clone, Debug)]
pub struct Reference {
    pub key: String,
    pub kind: String,
    pub step_id: Option<String>,
    pub trigger_id: Option<String>,
    pub label: String,
    pub path: Vec<Value>,
    pub value: String,
}

struct StepRef {
    field: &'static str,
    kind: &'static str,
    label: &'static str,
    many: bool,
}

const fn sr(field: &'static str, kind: &'static str, label: &'static str) -> StepRef {
    StepRef { field, kind, label, many: false }
}
const fn srm(field: &'static str, kind: &'static str, label: &'static str) -> StepRef {
    StepRef { field, kind, label, many: true }
}

fn step_refs(kind: &str) -> Vec<StepRef> {
    match kind {
        "send" => vec![
            sr("channelAccountId", "channel-account", "a sender"),
            sr("emailTemplateId", "template", "an email template"),
            sr("templateId", "template", "a template"),
            srm("mediaFileIds", "other", "a media file"),
        ],
        "channel-window" | "interactive" => vec![sr("channelAccountId", "channel-account", "a Channel account")],
        "call" => vec![sr("channelAccountId", "channel-account", "a phone number")],
        "ai-call" => vec![sr("agentId", "other", "an AI agent"), sr("channelAccountId", "channel-account", "a phone number")],
        "voicemail-drop" => vec![sr("channelAccountId", "channel-account", "a phone number"), sr("recordingId", "other", "a voicemail recording")],
        "review-request" => vec![sr("channelAccountId", "channel-account", "a sender"), sr("sourceId", "other", "a review site"), sr("collectorId", "other", "a video collector")],
        "opportunity" | "find-opportunity" => vec![sr("pipelineId", "pipeline", "a pipeline"), sr("stageId", "other", "a pipeline stage")],
        "book-appointment" | "appointment-status" => vec![sr("calendarId", "calendar", "a Calendar")],
        "offer-access" => vec![sr("offerId", "other", "an Offer")],
        "badge" => vec![sr("badgeId", "other", "a badge")],
        "channel-access" => vec![sr("channelId", "other", "a private channel")],
        "affiliate" => vec![sr("campaignId", "other", "an affiliate campaign"), sr("affiliateId", "other", "an affiliate")],
        "webhook" => vec![sr("credentialId", "credential", "a credential")],
        "workflow" => vec![srm("workflowIds", "workflow", "a workflow")],
        "approval" => vec![srm("approverIds", "user", "an approver")],
        "assign" => vec![srm("userIds", "user", "a User")],
        "task" => vec![sr("otherwise", "user", "a User for a Record with no owner")],
        _ => vec![],
    }
}

fn article(label: &str) -> String {
    let text = format!("a {label}");
    match label.chars().next() {
        Some(c) if "AEIOU".contains(c) => format!("an {label}"),
        _ => text,
    }
}

fn reference(key: String, kind: &str, step_id: Option<&str>, trigger_id: Option<&str>, label: impl Into<String>, path: Vec<Value>, value: &str) -> Reference {
    Reference { key, kind: kind.to_owned(), step_id: step_id.map(str::to_owned), trigger_id: trigger_id.map(str::to_owned), label: label.into(), path, value: value.to_owned() }
}

pub fn references(definition: &Value) -> Vec<Reference> {
    let mut out = Vec::new();
    for trigger in triggers_of(definition) {
        let tid = ss(&trigger, "id").unwrap_or("");
        for r in trigger_refs(ss(&trigger, "kind").unwrap_or("")) {
            if let Some(value) = trigger.get("options").and_then(|o| o.get(r.option)).and_then(Value::as_str).filter(|v| !v.is_empty()) {
                out.push(reference(format!("{tid}.{}", r.option), r.binding, None, Some(tid), article(r.label), vec![json!("options"), json!(r.option)], value));
            }
        }
    }
    for step in steps_of(definition) {
        let id = step_id(&step);
        let kind = kind_of(&step);
        for r in step_refs(kind) {
            let value = step.get(r.field);
            if r.many && value.is_some_and(Value::is_array) {
                for (i, item) in value.and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
                    if let Some(item) = item.as_str() {
                        out.push(reference(format!("{id}.{}.{i}", r.field), r.kind, Some(id), None, r.label, vec![json!(r.field), json!(i)], item));
                    }
                }
            } else if let Some(value) = value.and_then(Value::as_str).filter(|v| !v.is_empty()) {
                out.push(reference(format!("{id}.{}", r.field), r.kind, Some(id), None, r.label, vec![json!(r.field)], value));
            }
        }
        if kind == "notify" {
            for (i, to) in step.get("to").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
                if to.is_object() {
                    let user = to.get("userId").and_then(Value::as_str).unwrap_or("");
                    out.push(reference(format!("{id}.to.{i}"), "user", Some(id), None, "a User to notify", vec![json!("to"), json!(i), json!("userId")], user));
                }
            }
        }
        if kind == "task" || kind == "manual-action" {
            if let Some(user) = step.get("assignee").and_then(Value::as_object).and_then(|a| a.get("userId")) {
                out.push(reference(format!("{id}.assignee"), "user", Some(id), None, "an assignee", vec![json!("assignee"), json!("userId")], user.as_str().unwrap_or("")));
            }
        }
        if kind == "code" {
            if let Some(secrets) = step.get("secrets").and_then(Value::as_object) {
                for (name, sid) in secrets {
                    out.push(reference(format!("{id}.secrets.{name}"), "credential", Some(id), None, "a credential", vec![json!("secrets"), json!(name)], sid.as_str().unwrap_or("")));
                }
            }
        }
        for field in ["target", "to"] {
            let label_id = step.get(field).filter(|v| v.is_object()).and_then(|v| v.get("linked")).and_then(|l| l.get("labelId")).and_then(Value::as_str).filter(|l| !l.is_empty());
            if let Some(label_id) = label_id {
                out.push(reference(format!("{id}.{field}.linked.labelId"), "other", Some(id), None, "a link label", vec![json!(field), json!("linked"), json!("labelId")], label_id));
            }
        }
        if kind == "find-create" {
            if let Some(label_id) = step.get("link").and_then(|l| l.get("labelId")).and_then(Value::as_str).filter(|l| !l.is_empty()) {
                out.push(reference(format!("{id}.link.labelId"), "other", Some(id), None, "a link label", vec![json!("link"), json!("labelId")], label_id));
            }
        }
        if kind == "tool" && ss(&step, "tool") == Some("calendars.links.create") {
            if let Some(calendar) = step.get("input").and_then(|i| i.get("calendarId")).and_then(Value::as_str).filter(|c| !c.is_empty()) {
                out.push(reference(format!("{id}.input.calendarId"), "calendar", Some(id), None, "a Calendar", vec![json!("input"), json!("calendarId")], calendar));
            }
        }
        if kind == "tool" && ss(&step, "tool") == Some("contacts.merge.apply") {
            for field in ["keepId", "mergeId"] {
                if let Some(rid) = step.get("input").and_then(|i| i.get(field)).and_then(Value::as_str).filter(|c| !c.is_empty()) {
                    out.push(reference(format!("{id}.input.{field}"), "other", Some(id), None, "a Contact to merge", vec![json!("input"), json!(field)], rid));
                }
            }
        }
        if kind == "call" {
            if let Some(user) = step.get("ringFirst").and_then(Value::as_object).and_then(|r| r.get("userId")) {
                out.push(reference(format!("{id}.ringFirst"), "user", Some(id), None, "a User to ring first", vec![json!("ringFirst"), json!("userId")], user.as_str().unwrap_or("")));
            }
        }
    }
    out
}

pub fn bindings_for(definition: &Value) -> Vec<Value> {
    references(definition)
        .into_iter()
        .map(|r| json!({ "key": r.key, "kind": r.kind, "stepId": r.step_id, "triggerId": r.trigger_id, "label": r.label, "value": null, "path": r.path }))
        .collect()
}

pub fn apply_binding(definition: &Value, binding: &Value, id: &str) -> Value {
    let mut copy = definition.clone();
    let step_id_ = binding.get("stepId").and_then(Value::as_str);
    let trigger_id = binding.get("triggerId").and_then(Value::as_str);
    let holder = match step_id_ {
        Some(sid) => copy.get_mut("steps").and_then(Value::as_array_mut).and_then(|steps| steps.iter_mut().find(|s| step_id(s) == sid)),
        None => copy.get_mut("triggers").and_then(Value::as_array_mut).and_then(|ts| ts.iter_mut().find(|t| t.get("id").and_then(Value::as_str) == trigger_id && trigger_id.is_some())),
    };
    let Some(holder) = holder else { return copy };
    let path = binding.get("path").and_then(Value::as_array).cloned().unwrap_or_default();
    let Some((last, init)) = path.split_last() else { return copy };
    let mut at = holder;
    for part in init {
        let next = match (part, &mut *at) {
            (Value::String(k), Value::Object(map)) => map.get_mut(k),
            (Value::Number(n), Value::Array(items)) => n.as_u64().and_then(|i| items.get_mut(i as usize)),
            (Value::Number(n), Value::Object(map)) => map.get_mut(&n.to_string()),
            _ => None,
        };
        match next {
            Some(v) if v.is_object() || v.is_array() => at = v,
            _ => return copy,
        }
    }
    match (last, at) {
        (Value::String(k), Value::Object(map)) => {
            map.insert(k.clone(), Value::String(id.to_owned()));
        }
        (Value::Number(n), Value::Array(items)) => {
            if let Some(i) = n.as_u64().map(|i| i as usize) {
                if i < items.len() {
                    items[i] = Value::String(id.to_owned());
                } else {
                    while items.len() < i {
                        items.push(Value::Null);
                    }
                    items.push(Value::String(id.to_owned()));
                }
            }
        }
        (Value::Number(n), Value::Object(map)) => {
            map.insert(n.to_string(), Value::String(id.to_owned()));
        }
        (Value::String(k), Value::Array(items)) => {
            if let Ok(i) = k.parse::<usize>() {
                if i < items.len() {
                    items[i] = Value::String(id.to_owned());
                }
            }
        }
        _ => {}
    }
    copy
}

pub fn live_bindings(definition: &Value, bindings: &[Value]) -> Vec<Value> {
    let steps = step_ids(definition);
    let triggers: BTreeSet<String> = triggers_of(definition).iter().filter_map(|t| t.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    bindings
        .iter()
        .filter(|b| match b.get("stepId").and_then(Value::as_str) {
            Some(sid) => steps.contains(sid),
            None => b.get("triggerId").and_then(Value::as_str).is_some_and(|t| triggers.contains(t)),
        })
        .cloned()
        .collect()
}

pub fn public_binding(binding: &Value) -> Value {
    json!({
        "key": binding.get("key").cloned().unwrap_or(Value::Null),
        "kind": binding.get("kind").cloned().unwrap_or(Value::Null),
        "stepId": binding.get("stepId").cloned().unwrap_or(Value::Null),
        "triggerId": binding.get("triggerId").cloned().unwrap_or(Value::Null),
        "label": binding.get("label").cloned().unwrap_or(Value::Null),
        "value": binding.get("value").cloned().unwrap_or(Value::Null),
    })
}

pub fn replace_text(definition: &Value, find: &str, replacement: &str) -> (Value, usize) {
    let mut changed = 0usize;
    fn walk(value: &Value, find: &str, replacement: &str, changed: &mut usize) -> Value {
        match value {
            Value::String(s) => {
                if !s.contains(find) {
                    return value.clone();
                }
                *changed += 1;
                if find.is_empty() {
                    let units: Vec<u16> = s.encode_utf16().collect();
                    return Value::String(units.iter().map(|u| String::from_utf16_lossy(&[*u])).collect::<Vec<_>>().join(replacement));
                }
                Value::String(s.split(find).collect::<Vec<_>>().join(replacement))
            }
            Value::Array(items) => Value::Array(items.iter().map(|v| walk(v, find, replacement, changed)).collect()),
            Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), if k == "id" || k == "kind" { v.clone() } else { walk(v, find, replacement, changed) })).collect()),
            other => other.clone(),
        }
    }
    let steps: Vec<Value> = steps_of(definition).iter().map(|s| walk(s, find, replacement, &mut changed)).collect();
    let triggers: Vec<Value> = triggers_of(definition).iter().map(|t| walk(t, find, replacement, &mut changed)).collect();
    let mut out = definition.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("steps".into(), Value::Array(steps));
        obj.insert("triggers".into(), Value::Array(triggers));
    }
    (out, changed)
}

pub fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    canonical(a) == canonical(b)
}

pub fn canonical(value: Option<&Value>) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Array(items) => Value::Array(items.iter().map(sort).collect()),
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort_by(|a, b| madops_base::json::js_cmp(a, b));
                Value::Object(keys.into_iter().map(|k| (k.clone(), sort(&map[k]))).collect())
            }
            other => other.clone(),
        }
    }
    match value {
        None => "undefined".to_owned(),
        Some(v) => stringify(&sort(v)),
    }
}

pub fn compare(from: &Value, to: &Value) -> Value {
    let before: BTreeMap<String, Value> = steps_of(from).into_iter().map(|s| (step_id(&s).to_owned(), s)).collect();
    let after_ids: BTreeSet<String> = step_ids(to);
    let to_steps = steps_of(to);
    let added: Vec<Value> = to_steps.iter().filter(|s| !before.contains_key(step_id(s))).map(|s| json!({ "stepId": step_id(s), "kind": kind_of(s) })).collect();
    let removed: Vec<Value> = steps_of(from).iter().filter(|s| !after_ids.contains(step_id(s))).map(|s| json!({ "stepId": step_id(s), "kind": kind_of(s) })).collect();
    let changed: Vec<Value> = to_steps
        .iter()
        .filter_map(|s| {
            let old = before.get(step_id(s))?;
            let a = old.as_object().cloned().unwrap_or_default();
            let b = s.as_object().cloned().unwrap_or_default();
            let mut keys: Vec<String> = Vec::new();
            for k in a.keys().chain(b.keys()) {
                if !keys.contains(k) {
                    keys.push(k.clone());
                }
            }
            let mut fields: Vec<String> = keys.into_iter().filter(|k| k != "next" && !same(a.get(k), b.get(k))).collect();
            fields.sort_by(|x, y| madops_base::json::js_cmp(x, y));
            if fields.is_empty() { None } else { Some(json!({ "stepId": step_id(s), "kind": kind_of(s), "fields": fields })) }
        })
        .collect();
    json!({ "added": added, "removed": removed, "changed": changed })
}

pub fn rename_steps(steps: &[Value], new_id: &dyn Fn(&str) -> String) -> Vec<Value> {
    let map: HashMap<String, String> = steps.iter().map(|s| (step_id(s).to_owned(), new_id(step_id(s)))).collect();
    let rename = |id: &Value| -> Value {
        match id.as_str() {
            Some(s) => Value::String(map.get(s).cloned().unwrap_or_else(|| s.to_owned())),
            None => id.clone(),
        }
    };
    steps
        .iter()
        .map(|step| {
            let mut copy = step.clone();
            let kind = kind_of(step).to_owned();
            if let Some(obj) = copy.as_object_mut() {
                let id = step_id(step).to_owned();
                obj.insert("id".into(), Value::String(map.get(&id).cloned().unwrap_or(id)));
                if let Some(next) = obj.get("next").cloned() {
                    obj.insert("next".into(), rename(&next));
                }
                if let Some(Value::Array(branches)) = obj.get_mut("branches") {
                    for b in branches.iter_mut() {
                        if let Some(next) = b.get("next").cloned() {
                            if let Some(bo) = b.as_object_mut() {
                                bo.insert("next".into(), rename(&next));
                            }
                        }
                    }
                }
                if kind == "goto" {
                    if let Some(target) = obj.get("target").cloned() {
                        obj.insert("target".into(), rename(&target));
                    }
                }
                if kind == "loop" {
                    if let Some(body) = obj.get("body").cloned() {
                        obj.insert("body".into(), rename(&body));
                    }
                }
            }
            copy
        })
        .collect()
}

pub const WORKFLOW_FIELDS: MergeGrammar = MergeGrammar { open_braces: true };

fn blank(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || value.and_then(Value::as_str) == Some("")
}

pub type StepValues<'a> = &'a dyn Fn(&str, Option<&MergeSpot>) -> Option<Value>;

pub fn render(source: &str, values: StepValues, as_data: bool) -> String {
    replace_merge_fields(
        source,
        |u| {
            let mut spot = merge_spot_at(source, u.index);
            if as_data {
                spot.as_data = true;
            }
            let value = values(&u.field, Some(&spot));
            if blank(value.as_ref()) {
                return u.fallback.as_deref().map(|f| js_trim(f).to_owned()).unwrap_or_default();
            }
            text(value.as_ref())
        },
        WORKFLOW_FIELDS,
    )
}

pub fn render_quoting(source: &str, values: StepValues, quote: &dyn Fn(&str) -> bool, quoted: &mut Vec<String>) -> String {
    replace_merge_fields(
        source,
        |u| {
            let spot = merge_spot_at(source, u.index);
            let value = values(&u.field, Some(&spot));
            if blank(value.as_ref()) {
                return u.fallback.as_deref().map(|f| js_trim(f).to_owned()).unwrap_or_default();
            }
            if !quote(&u.field) {
                return text(value.as_ref());
            }
            let r = format!("[website data {}]", quoted.len() + 1);
            quoted.push(format!("{r} {}: {}", u.field, stringify(&Value::String(text(value.as_ref())))));
            r
        },
        WORKFLOW_FIELDS,
    )
}

pub fn render_deep(value: &Value, values: StepValues) -> Value {
    match value {
        Value::String(s) => {
            if let Some(whole) = only_merge_field(s, WORKFLOW_FIELDS) {
                if whole.fallback.is_none() && !whole.field.is_empty() {
                    let spot = MergeSpot { as_data: true, ..MergeSpot::default() };
                    if let Some(v) = values(&whole.field, Some(&spot)) {
                        return v;
                    }
                }
            }
            Value::String(render(s, values, false))
        }
        Value::Array(items) => Value::Array(items.iter().map(|v| render_deep(v, values)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), render_deep(v, values))).collect()),
        other => other.clone(),
    }
}

pub fn merge_fields(value: &Value) -> Vec<String> {
    match value {
        Value::String(s) => merge_field_uses(s, WORKFLOW_FIELDS).into_iter().map(|u| u.field).collect(),
        Value::Array(items) => items.iter().flat_map(merge_fields).collect(),
        Value::Object(map) => map.values().flat_map(merge_fields).collect(),
        _ => Vec::new(),
    }
}

pub fn engine_steps(definition: &Value) -> Option<Vec<Value>> {
    let mut out = Vec::new();
    for step in steps_of(definition) {
        if disabled(&step) {
            continue;
        }
        match kind_of(&step) {
            "tool" => out.push(json!({ "kind": "tool", "tool": ss(&step, "tool"), "input": step.get("input").cloned().unwrap_or(json!({})) })),
            "tags" => out.push(json!({
                "kind": "tool",
                "tool": if ss(&step, "action") == Some("add") { "records.tags.add" } else { "records.tags.remove" },
                "input": { "recordId": "{{record.id}}", "tags": step.get("tags").cloned().unwrap_or(json!([])) },
            })),
            "note" => out.push(json!({ "kind": "tool", "tool": "records.notes.create", "input": { "recordIds": ["{{record.id}}"], "body": step.get("body").cloned().unwrap_or(Value::Null) } })),
            _ => return None,
        }
    }
    Some(out)
}

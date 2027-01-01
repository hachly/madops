// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::LazyLock;

use madops_base::context::{CallResult, Ctx};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::javascript::{as_run, no_main, script_problem};
use madops_base::json::stringify;
use madops_base::record::filter::{wrong_operator, wrong_value};
use madops_base::record::merge::{MergeSpot, fill_merge_fields_as, merge_spot_at, no_value_words, said_once, whole_sentences};
use madops_base::record::merge_text;
use madops_base::record::merge_fields::{canonical_merge_field, contact_merge_field, contact_name_field, of_a_run};
use madops_base::shared::html_text::shown_words;
use madops_base::shared::wall_clock::is_local_date;
use madops_base::shared::{MergeFieldUse, MergeGrammar, escape_html, first_said, is_email, merge_field_uses, only_merge_field, replace_merge_fields};
use madops_base::z::{Issue, PathItem, Schema, js_trim, unknown_fields};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::catalogue::{OPTION_VALUES, SENDING_KINDS, choice_limit, fact_path_of, in_money, money_facts, reaches_contact, step_branch_ids, trigger_refs, trigger_spec};
use crate::inbound::header_name_problem;
use crate::js::{is_object, number, string, text, type_of};
use crate::schemas::{CODE_FORM, DEFINITION, FORMAT, FORMATS_READ, SETTINGS, STEP_KINDS, STEP_SCHEMA, trigger};
use crate::publishing::enrolled_kind;
use crate::tools::ai_step::decides;
use crate::tools::group_actions::GROUP_TOOL;
use crate::tools::plans::find_tool;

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
    pub kept: Option<&'a (dyn Fn(&str, &str) -> bool + Send + Sync)>,
}

pub fn unknown_settings(item: &Value) -> Vec<(String, String)> {
    let kind = kind_of(item);
    let (given, known, what): (&Value, Vec<&str>, String) = if let Some(spec) = trigger_spec(kind) {
        (item.get("options").unwrap_or(&Value::Null), spec.options.iter().map(|o| o.name).collect(), format!("The {kind} trigger"))
    } else if let Some(shape) = STEP_SCHEMA.get(kind).and_then(Schema::shape) {
        (item, shape.iter().map(|(name, _)| name.as_str()).collect(), format!("The {kind} step"))
    } else {
        return Vec::new();
    };
    let own: Vec<&str> = known.iter().copied().filter(|k| !["id", "name", "kind", "disabled", "next"].contains(k)).collect();
    let has = if own.is_empty() { "it has none".to_owned() } else { format!("it has {}", own.join(", ")) };
    let unknown = given.as_object().into_iter().flatten().map(|(name, _)| name).filter(|name| !known.contains(&name.as_str()));
    let mut out: Vec<(String, String)> = unknown.map(|name| (name.clone(), format!("{what} has no setting \"{name}\"; {has}."))).collect();
    let agent = STEP_SCHEMA.get(kind).and_then(|step| step.field("agent")).and_then(Schema::unwrap).and_then(Schema::shape);
    if let (Some(shape), Some(given)) = (agent, item.get("agent").and_then(Value::as_object)) {
        let known: Vec<&str> = shape.iter().map(|(name, _)| name.as_str()).collect();
        let unknown = given.keys().filter(|name| !known.contains(&name.as_str()));
        out.extend(unknown.map(|name| (format!("agent.{name}"), format!("{what}'s agent has no setting \"{name}\"; it has {}.", known.join(", ")))));
    }
    out
}

fn unknown_inside(item: &Value) -> Vec<(String, String)> {
    let kind = kind_of(item);
    let is_trigger = trigger_spec(kind).is_some();
    let mut out: Vec<FieldProblem> = Vec::new();
    let mut look = |at: String, schema: &Schema, given: &Value| out.extend(unknown_fields(schema, given).into_iter().map(|p| FieldProblem::new(format!("{at}{}", p.path), p.message)));
    if is_trigger {
        look(String::new(), &trigger(), item);
    } else if let Some(schema) = STEP_SCHEMA.get(kind) {
        look(String::new(), &schema.clone().omit(&["branches"]), item);
        let mut branch = schema.field("branches");
        while let Some(inner) = branch.and_then(Schema::unwrap) {
            branch = Some(inner);
        }
        for (n, given) in item.get("branches").and_then(Value::as_array).into_iter().flatten().enumerate() {
            branch.into_iter().for_each(|branch| look(format!("branches.{n}."), &branch.clone().strip(), given));
        }
        if let Some(tool) = ss(item, "tool").filter(|_| kind == "tool").and_then(find_tool) {
            look("input.".to_owned(), &tool.input, item.get("input").unwrap_or(&Value::Null));
        }
    }
    let what = if is_trigger { "trigger" } else { "step" };
    out.into_iter().map(|p| (p.path.clone(), format!("The {kind} {what} has no setting \"{}\". {}", p.path, p.message))).collect()
}

pub fn refused_on_save(item: &Value) -> Vec<(String, String)> {
    let options = if trigger_spec(kind_of(item)).is_some() { "options." } else { "" };
    let recurring = kind_of(item) == "invoice" && ss(item, "document") == Some("recurring-invoice");
    let unknown = unknown_settings(item).into_iter().map(|(name, message)| (format!("{options}{name}"), message));
    let unsent = recurring.then(|| ("document".to_owned(), "A workflow does not send a recurring invoice yet; choose an invoice or an estimate.".to_owned()));
    unknown.chain(unknown_inside(item)).chain(unsent).chain(clashing(item)).collect()
}

pub fn clashing(step: &Value) -> Vec<(String, String)> {
    let given = |of: &Value, names: &[&'static str]| -> Vec<&'static str> { names.iter().copied().filter(|name| of.get(name).is_some_and(|v| !v.is_null())).collect() };
    let mut out: Vec<(String, String)> = Vec::new();
    match kind_of(step) {
        "wait" => {
            let until = step.get("until").unwrap_or(&Value::Null);
            let ways = given(step, &["for", "until", "event", "conditions"]);
            if ways.len() > 1 {
                out.push((ways[1].to_owned(), format!("A wait goes by one of for, until, event and conditions; this one has {}. Keep one, and put the other in a wait of its own.", ways.join(" and "))));
            }
            let ends = given(until, &["at", "field", "appointment", "recurring", "weekday"]);
            if ends.len() > 1 {
                out.push((format!("until.{}", ends[1]), format!("A wait ends by one of at, field, appointment, recurring and weekday; this one has {}. Keep one.", ends.join(" and "))));
            }
            let timed = !given(until, &["time"]).is_empty();
            if timed && !given(until, &["at", "recurring"]).is_empty() {
                out.push(("until.time".to_owned(), "\"time\" goes with a weekday, a field or an appointment, or stands alone; \"at\" and \"recurring\" have their own time.".to_owned()));
            }
            if timed && until.get("appointment").and_then(|a| a.get("offsetMinutes")).and_then(Value::as_f64).is_some_and(|minutes| minutes % 1440.0 != 0.0) {
                out.push(("until.appointment.offsetMinutes".to_owned(), "With a \"time\", the wait ends at that hour, whole days from the appointment's day: give offsetMinutes in whole days, such as -1440 for the day before or 0 for the day itself.".to_owned()));
            }
            if !given(step, &["advanceWindow"]).is_empty() && !(given(step, &["event", "conditions"]).is_empty() && given(until, &["recurring"]).is_empty()) {
                out.push(("advanceWindow".to_owned(), "\"advanceWindow\" goes with a wait for a time or a date only.".to_owned()));
            }
        }
        "loop" if given(step, &["over", "times"]).len() > 1 => out.push(("times".to_owned(), "A loop goes over a list or runs a number of times; give over or times, not both.".to_owned())),
        "goal" => {
            let bought = given(step, &["productId", "offerId"]);
            if bought.len() > 1 {
                out.push(("offerId".to_owned(), "A goal waits for one Product or one Offer to be bought; give productId or offerId, not both.".to_owned()));
            } else if let Some(name) = bought.first().filter(|_| step.get("condition").and_then(|c| ss(c, "event")) != Some("purchase")) {
                out.push(((*name).to_owned(), format!("{name} goes with the event \"purchase\" only.")));
            }
        }
        "book-appointment" if ss(step, "when") != Some("given") && !given(step, &["start"]).is_empty() => {
            out.push(("start".to_owned(), "\"start\" is used with \"when\": \"given\" only; otherwise the step books the next open time.".to_owned()));
        }
        _ => {}
    }
    out
}

fn format_1_paths(step: &Value) -> Vec<(String, Vec<String>, usize)> {
    let of = |paths: &[(&str, &[&str])]| paths.iter().enumerate().map(|(at, (id, words))| ((*id).to_owned(), words.iter().map(|w| (*w).to_owned()).collect(), at)).collect();
    let met = met_path(step);
    match kind_of(step) {
        "wait" if step.get("event").is_some() => of(&[(met, &[met, "happened", "replied", "yes", "opened", "completed", "booked", "clicked", "paid"]), ("timed-out", &["timed-out", "no-reply", "no", "timeout", "not-opened", "not-clicked", "not-paid", "unpaid"])]),
        "wait" => of(&[(met, &[met, "met", "yes"]), ("timed-out", &["timed-out", "timeout", "not-met", "no"])]),
        "approval" => of(&[("approved", &["approved", "approve", "yes"]), ("rejected", &["rejected", "reject", "no"]), ("no-answer", &["no-answer", "expired", "timeout"])]),
        "webhook" => of(&[("success", &["success", "ok"]), ("failure", &["failure", "failed", "error"])]),
        "channel-window" => of(&[("open", &["open"]), ("closed", &["closed"])]),
        "charge" => of(&[("paid", &[]), ("failed", &[]), ("unknown", &[])]),
        "find-opportunity" => of(&[("found", &[]), ("none", &[])]),
        "ai" if decides(step) => vec![("unsure".to_owned(), vec!["unsure".to_owned()], usize::MAX)],
        "code" | "ai" => of(&[("success", &[]), ("failure", &[])]),
        "interactive" => {
            let choices = crate::js::strings(step.get("choices"));
            let silent = ["no-answer", "no answer", "timeout", "none"].map(str::to_owned).to_vec();
            let last = ("no-answer".to_owned(), silent, choices.len());
            choices.iter().enumerate().map(|(at, choice)| (choice_path(at), vec![choice.to_lowercase()], at)).chain([last]).collect()
        }
        _ => Vec::new(),
    }
}

pub fn met_path(step: &Value) -> &str {
    let given = step.get("branches").and_then(Value::as_array).into_iter().flatten().filter_map(|b| ss(b, "id"));
    given.into_iter().find(|id| ["happened", "replied", "opened", "completed", "booked"].contains(id)).unwrap_or("happened")
}

pub fn choice_path(at: usize) -> String {
    format!("choice-{}", at + 1)
}

static BARE_FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(trigger|steps|record|contact|custom_values)(\.[\w-]+)+$").expect("bare field"));

fn bare_list(step: &Value) -> Option<String> {
    let over = js_trim(ss(step, "over").filter(|_| kind_of(step) == "loop")?);
    BARE_FIELD.is_match(over).then(|| format!("{{{{{over}}}}}"))
}

fn renewed(item: &Value) -> Option<Value> {
    let mut out = item.clone();
    match kind_of(item) {
        "loop" => out["over"] = json!(bare_list(item)?),
        "assign" => drop(out.as_object_mut()?.remove("turns")?),
        "checkout.abandoned" => {
            let options = out.get_mut("options")?.as_object_mut()?;
            options.get("afterMinutes").filter(|minutes| minutes.as_f64() == Some(60.0))?;
            options.remove("afterMinutes");
        }
        "ai" => {
            let agent = out.get_mut("agent")?.as_object_mut()?;
            (agent.get("webSearch") == Some(&json!(false))).then_some(())?;
            agent.remove("webSearch");
        }
        _ => return None,
    }
    Some(out)
}

pub fn upgraded(raw: &Value) -> Cow<'_, Value> {
    let items = |list: &str| raw.get(list).and_then(Value::as_array).into_iter().flatten();
    if items("steps").chain(items("triggers")).any(|item| renewed(item).is_some()) {
        let mut out = raw.clone();
        for list in ["steps", "triggers"] {
            for item in out.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(new) = renewed(item) {
                    *item = new;
                }
            }
        }
        return Cow::Owned(upgraded(&out).into_owned());
    }
    if raw.get("format").and_then(Value::as_f64) != Some(1.0) {
        return Cow::Borrowed(raw);
    }
    let mut out = raw.clone();
    out["format"] = json!(FORMAT);
    for step in out.get_mut("steps").and_then(Value::as_array_mut).into_iter().flatten() {
        let (paths, taken_ids) = (format_1_paths(step), path_ids(step));
        if paths.is_empty() {
            continue;
        }
        let Some(old) = step.get_mut("branches").and_then(Value::as_array_mut) else { continue };
        let is = |branch: &Value, key: &str, word: &str| ss(branch, key).unwrap_or("").to_lowercase() == word;
        let mut taken: Vec<(usize, Value)> = Vec::new();
        for (id, words, at) in &paths {
            let found = old
                .iter()
                .position(|b| if words.is_empty() { is(b, "id", id) } else { words.iter().any(|w| !w.is_empty() && (is(b, "id", w) || is(b, "name", w))) })
                .or_else(|| (*at < old.len()).then_some(*at));
            if let Some(found) = found {
                let mut path = old[found].clone();
                if path.is_object() {
                    path["id"] = json!(id);
                }
                taken.push((found, path));
            }
        }
        for (n, branch) in old.iter().enumerate() {
            let known = taken_ids.as_ref().is_none_or(|ids| ids.iter().any(|id| ss(branch, "id") == Some(id)));
            if known && !taken.iter().any(|(at, path)| *at == n || path.get("id") == branch.get("id")) {
                taken.push((n, branch.clone()));
            }
        }
        taken.sort_by_key(|(at, _)| *at);
        *old = taken.into_iter().map(|(_, path)| path).collect();
    }
    if out.get("steps") == raw.get("steps") { Cow::Borrowed(raw) } else { Cow::Owned(out) }
}

pub fn parse_definition(raw: &Value, prefix: &str, options: &ParseOptions) -> Result<Value, ToolError> {
    let raw = upgraded(raw);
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
        problems.extend(refused_settings(item, &at, options));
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
        problems.extend(refused_settings(item, &at, options));
        let own = check_step(item, kind, &at, options);
        if !own.is_empty() {
            problems.extend(own);
            continue;
        }
        match STEP_SCHEMA.get(kind).map(|s| s.parse(item)) {
            Some(Err(issues)) => problems.extend(issues_at(&at, &issues)),
            Some(Ok(mut step)) => {
                if ss(&step, "html").is_some_and(|html| js_trim(html).is_empty()) {
                    step.as_object_mut().map(|step| step.shift_remove("html"));
                }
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
    let own: Map<String, Value> = raw.iter().filter(|(part, _)| !["triggers", "steps"].contains(&part.as_str())).map(|(part, given)| (part.clone(), given.clone())).collect();
    let unknown = unknown_fields(&DEFINITION, &Value::Object(own)).into_iter().filter(|p| !options.kept.is_some_and(|kept| kept("", &p.path)));
    problems.extend(unknown.map(|p| FieldProblem::new(format!("{prefix}.{}", p.path), format!("A Workflow has no setting \"{}\". {}", p.path, p.message))));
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
    ["Minutes", "Seconds", "Days", "days", "minScore"].iter().any(|s| name.ends_with(s))
}

const MATCH_TYPES: [&str; 7] = ["contains", "exact", "is", "starts", "starts-with", "startsWith", "not-contains"];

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
            if ["mapping", "keep", "mayAddContacts", "requireSignature", "channelAccountId"].contains(&option.name) {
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
        if opts.get("smartListId").and_then(Value::as_str).unwrap_or("").is_empty() {
            let asked = conditions(obj.get("filter").unwrap_or(&Value::Null));
            if asked.is_empty() || asked.iter().any(|c| c.field.starts_with("trigger.")) {
                opt(&mut out, "smartListId", "Say who enters: choose a smart list, or add conditions about the Contact.".to_owned());
            }
        }
        if let Some(date) = opts.get("date").filter(|v| !v.is_null()) {
            if !date.as_str().is_some_and(is_local_date) {
                opt(&mut out, "date", "The day it runs is a date, written 2026-12-01.".to_owned());
            }
        }
        if let Some(day) = opts.get("dayOfMonth").filter(|v| !v.is_null()) {
            if !day.as_f64().is_some_and(|n| n.fract() == 0.0 && (1.0..=31.0).contains(&n)) {
                opt(&mut out, "dayOfMonth", "The day of the month is a number from 1 to 31; 31 is the last day of every month.".to_owned());
            }
        }
    }
    if spec.kind == "inbound-webhook" {
        if let Some(header) = opts.get("secretHeader").filter(|v| !v.is_null()) {
            if let Some(why) = header_name_problem(header.as_str().unwrap_or("")) {
                opt(&mut out, "secretHeader", why);
            } else if opts.get("requireSignature") == Some(&Value::Bool(true)) {
                opt(&mut out, "secretHeader", "A request is signed or carries a secret header, not both: choose one.".to_owned());
            }
        }
        if opts.get("onceBy").is_some_and(|v| !v.is_null() && !v.as_str().is_some_and(|p| !p.is_empty() && js_trim(p) == p && p.len() <= 200)) {
            opt(&mut out, "onceBy", "Name the field that identifies a request, such as order.id.".to_owned());
        }
    }
    if spec.kind == "record.date" {
        if let (Some(field), Some(date_fields)) = (opts.get("field").and_then(Value::as_str), options.date_fields) {
            if let Some(dates) = date_fields(&enrolled_kind(item)) {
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
        let money = money_facts(&[spec.kind.to_owned()]);
        for condition in conditions(filter) {
            let field = condition.field.strip_prefix("trigger.").unwrap_or(&condition.field);
            let type_ = facts.get(in_money(field, &money).unwrap_or(field)).copied();
            if matches!(type_, Some("number") | Some("money"))
                && ["more_than", "less_than", "is", "is_not"].contains(&condition.op.as_str())
                && condition.value.is_some()
                && !number(condition.value.as_ref()).is_finite()
            {
                out.push(FieldProblem::new(format!("{at}.filter"), format!("{} is a number, so \"{}\" cannot be compared with it.", condition.field, text(condition.value.as_ref()))));
            } else if type_.is_some()
                && let Some(why) = wrong_operator(type_, &condition.field, &condition.op)
            {
                out.push(FieldProblem::new(format!("{at}.filter"), why));
            }
        }
    }
    out
}

pub fn path_ids(step: &Value) -> Option<Vec<String>> {
    match kind_of(step) {
        "interactive" => Some((0..arr_len(step, "choices")).map(choice_path).chain(["no-answer".to_owned()]).collect()),
        "ai" if decides(step) => None,
        "wait" => Some([met_path(step), "timed-out"].map(str::to_owned).to_vec()),
        kind => Some(step_branch_ids(kind)?.iter().map(|id| (*id).to_owned()).collect()),
    }
}

fn branch_id_problem(step: &Value) -> Option<String> {
    let ids = path_ids(step)?;
    let kind = kind_of(step);
    let branches = step.get("branches")?.as_array()?;
    let unknown: Vec<String> = branches.iter().filter_map(|b| ss(b, "id").filter(|id| !ids.iter().any(|i| i == id)).map(str::to_owned)).collect();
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

pub fn without_ignored(draft: &Value, old: &Value) -> Value {
    let mut out = draft.clone();
    for list in ["steps", "triggers"] {
        let before = old.get(list).and_then(Value::as_array).cloned().unwrap_or_default();
        for item in out.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten().filter(|item| !before.contains(item)) {
            let unknown = unknown_settings(item);
            let holder = if list == "triggers" { item.get_mut("options") } else { Some(item) };
            if let Some(holder) = holder.and_then(Value::as_object_mut) {
                for (name, _) in &unknown {
                    match name.strip_prefix("agent.") {
                        Some(name) => holder.get_mut("agent").and_then(Value::as_object_mut).and_then(|agent| agent.remove(name)),
                        None => holder.remove(name),
                    };
                }
            }
        }
    }
    out
}

fn refused_settings(item: &Value, at: &str, options: &ParseOptions) -> Vec<FieldProblem> {
    let id = ss(item, "id").unwrap_or("");
    refused_on_save(item).into_iter().filter(|(path, _)| !options.kept.is_some_and(|kept| kept(id, path))).map(|(path, message)| FieldProblem::new(format!("{at}.{path}"), message)).collect()
}

fn check_step(item: &Value, kind: &str, at: &str, options: &ParseOptions) -> Vec<FieldProblem> {
    let mut out: Vec<FieldProblem> = Vec::new();
    let say = |out: &mut Vec<FieldProblem>, path: &str, message: String| out.push(FieldProblem::new(if path.is_empty() { at.to_owned() } else { format!("{at}.{path}") }, message));
    if let Some(branches) = branch_id_problem(item) {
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
                say(&mut out, "choices", format!("This Channel takes at most {limit} choices; this step has {}.", choices.len()));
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
            if let Some(why) = import_problem(source).or_else(|| no_main(source, "step", CODE_FORM)) {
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

pub fn unreadable_code(step: &Value) -> Option<String> {
    let source = ss(step, "source").filter(|_| kind_of(step) == "code")?;
    no_main(source, "step", CODE_FORM).or_else(|| script_problem(&as_run(source)).map(|why| format!("The code cannot be read, so it would fail every time: {why}.")))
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

impl FlatCondition {
    pub fn field_on(&self, kind: &str, own: bool) -> Option<&str> {
        let field = match self.field.split_once('.') {
            Some(("record", rest)) => own.then_some(rest)?,
            Some((of, rest)) if of == kind => rest,
            Some(("contact" | "company" | "opportunity" | "ticket" | "task", _)) => return None,
            _ => &self.field,
        };
        Some(field.strip_prefix("fields.").unwrap_or(field))
    }

    fn unjudgeable(&self, kinds: &[&str]) -> Option<String> {
        let name = self.field.strip_prefix("trigger.").unwrap_or(&self.field);
        let money = money_facts(&kinds.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>());
        let name = in_money(name, &money).unwrap_or(name);
        let mut types: Vec<&str> = kinds.iter().filter_map(|k| trigger_spec(k)).flat_map(|spec| spec.facts.iter().filter(|f| f.name == name).map(|f| f.type_)).collect();
        types.sort_unstable();
        types.dedup();
        let type_ = if types.len() == 1 { types.pop() } else { None };
        let filled_later = !merge_fields(self.value.as_ref().unwrap_or(&Value::Null)).is_empty();
        wrong_operator(type_, &self.field, &self.op).or_else(|| if filled_later { None } else { wrong_value(&self.field, &self.op, self.value.as_ref()) })
    }
}

pub fn tested_by(step: &Value) -> Vec<(&'static str, FlatCondition)> {
    match kind_of(step) {
        "if-else" => step.get("branches").and_then(Value::as_array).into_iter().flatten().filter_map(|b| b.get("condition")).flat_map(conditions).map(|c| ("branches", c)).collect(),
        "wait" => step.get("conditions").and_then(|w| w.get("filter")).into_iter().flat_map(conditions).map(|c| ("conditions", c)).collect(),
        _ => Vec::new(),
    }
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

pub enum Makes {
    Named,
    Unnamed,
}

pub fn makes_awaited(step: &Value, event: &str) -> Option<Makes> {
    if disabled(step) {
        return None;
    }
    let tool = kind_of(step) == "tool";
    let does = if tool { ss(step, "tool")? } else { kind_of(step) };
    let given = if tool { step.get("input")? } else { step };
    let emails = ss(given, "channel") == Some("email") || given.get("channels").and_then(Value::as_array).is_some_and(|l| l.contains(&json!("email")));
    match (event, does) {
        ("task-completed", "task" | "tasks.create") | ("email-open", "email.send") => Some(Makes::Named),
        ("email-open", "send" | "interactive" | "review-request" | "conversations.send") if emails => Some(Makes::Named),
        ("email-open", "invoice" | "payments.documents.send" | "payments.invoices.send" | "payments.estimates.send") if emails => Some(Makes::Unnamed),
        _ => None,
    }
}

pub fn unmade_wait_warnings(definition: &Value) -> Vec<Value> {
    let steps = steps_of(definition);
    let mut out = Vec::new();
    for step in steps.iter().filter(|s| kind_of(s) == "wait" && !disabled(s)) {
        let id = step_id(step);
        let event = step.get("event").and_then(|e| ss(e, "kind")).unwrap_or("");
        let says = match event {
            "email-open" => "No step before this one sends an email, so any email the Contact opens ends this wait. Put the email step before it to wait for that email.",
            "task-completed" => "No step before this one adds a Task, so any Task completed for the Contact ends this wait. Put the Task step before it to wait for that Task.",
            _ => continue,
        };
        if !steps.iter().any(|s| makes_awaited(s, event).is_some() && reaches(definition, step_id(s), &|to| step_id(to) == id, None, None)) {
            out.push(problem(Some(id), None, format!("definition.steps.{id}.event"), says));
        }
    }
    out
}

const TEXT_FIELDS: [&str; 9] = ["firstName", "lastName", "email", "phone", "city", "companyName", "source", "timeZone", "type"];

pub fn reaches(definition: &Value, from: &str, until: &dyn Fn(&Value) -> bool, stop: Option<&str>, blocked: Option<&dyn Fn(&Value) -> bool>) -> bool {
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

pub fn start_of(definition: &Value) -> Option<String> {
    match triggers_of(definition).first() {
        Some(trigger) => ss(trigger, "start").map(str::to_owned),
        None => steps_of(definition).first().map(|s| step_id(s).to_owned()),
    }
}

fn starts(definition: &Value) -> Vec<String> {
    let triggers = triggers_of(definition);
    if triggers.is_empty() {
        return start_of(definition).into_iter().collect();
    }
    triggers.iter().filter_map(|t| ss(t, "start").map(str::to_owned)).collect()
}

pub fn loose_steps(definition: &Value) -> Vec<Value> {
    let steps = steps_of(definition);
    let led = std::cell::RefCell::new(HashSet::new());
    for start in starts(definition) {
        reaches(definition, &start, &|s| {
            led.borrow_mut().insert(step_id(s).to_owned());
            false
        }, None, None);
    }
    let pointed = |id: &str| steps.iter().any(|s| step_id(s) != id && exits(s).into_iter().flatten().any(|next| next == id));
    steps.iter().filter(|s| !disabled(s) && !led.borrow().contains(step_id(s)) && (kind_of(s) == "goal" || !pointed(step_id(s)))).cloned().collect()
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
    if context.rollback != Some(true) && steps_of(definition).is_empty() {
        out.push(problem(None, None, "definition.steps", "The workflow has no step that does anything; add a step."));
    }
    let triggers = triggers_of(definition);
    for trigger in &triggers {
        let tid = ss(trigger, "id").unwrap_or("");
        if trigger_spec(ss(trigger, "kind").unwrap_or("")).is_none() && context.rollback != Some(true) {
            out.push(problem(None, Some(tid), format!("definition.triggers.{tid}.kind"), "This trigger no longer exists, so it starts nothing; change it or delete it."));
        }
        if let Some(start) = trigger.get("start").and_then(Value::as_str) {
            if !ids.contains(start) {
                out.push(problem(None, Some(tid), format!("definition.triggers.{tid}.start"), format!("The trigger starts at step {start}, which is not in the workflow.")));
            }
        }
        if let Some(field) = conditions(trigger.get("filter").unwrap_or(&Value::Null)).iter().find_map(|c| merge_fields(c.value.as_ref()?).into_iter().next()).filter(|_| context.rollback != Some(true)) {
            out.push(problem(None, Some(tid), format!("definition.triggers.{tid}.filter"), format!("A trigger's filter compares with fixed words, so {{{{{field}}}}} is not filled in; compare with it in an If/Else step instead.")));
        }
        let options = trigger.get("options");
        let account = trigger_spec(ss(trigger, "kind").unwrap_or("")).filter(|spec| spec.options.iter().any(|o| o.required && o.name == "channelAccountId"));
        if let Some(spec) = account.filter(|_| context.rollback != Some(true) && options.and_then(|o| ss(o, "channelAccountId")).is_none_or(str::is_empty)) {
            let label = trigger_refs(spec.kind).into_iter().find(|r| r.option == "channelAccountId").map_or("Channel account", |r| r.label);
            out.push(problem(None, Some(tid), format!("definition.triggers.{tid}.options.channelAccountId"), format!("Choose {} for this trigger before publishing.", article(label))));
        }
        let match_ = options.and_then(|o| o.get("match")).filter(|m| !m.is_null() && context.rollback != Some(true));
        if match_.is_some_and(|m| !m["type"].as_str().is_some_and(|t| MATCH_TYPES.contains(&t)) || m["phrase"].as_str().is_none_or(|p| js_trim(p).is_empty())) {
            out.push(problem(None, Some(tid), format!("definition.triggers.{tid}.options.match"), "Say how the words must match: {\"type\": \"exact\", \"phrase\": \"YES\"}, or type contains, starts-with or not-contains."));
        }
        let day = options.and_then(|o| o.get("date"));
        if ss(trigger, "kind") == Some("schedule")
            && options.and_then(|o| o.get("every")).and_then(Value::as_str) == Some("once")
            && !day.and_then(Value::as_str).is_some_and(is_local_date)
            && context.rollback != Some(true)
        {
            out.push(problem(None, Some(tid), format!("definition.triggers.{tid}.options.date"), "Choose the day this schedule runs once."));
        }
        let kind = ss(trigger, "kind").unwrap_or("");
        for c in trigger.get("filter").map(conditions).unwrap_or_default().iter().filter(|c| fact_path_of(kind, &c.field).is_some()) {
            if let Some(why) = c.unjudgeable(&[kind]) {
                out.push(problem(None, Some(tid), format!("definition.triggers.{tid}.filter"), why));
            }
        }
    }
    let steps = steps_of(definition);
    let below_first = |goal: &Value| steps.first().is_some_and(|first| reaches(definition, step_id(first), &|s| step_id(s) == step_id(goal), None, None));
    for goal in loose_steps(definition).iter().filter(|s| kind_of(s) == "goal" && context.rollback != Some(true) && !below_first(s)) {
        let id = step_id(goal);
        let name = ss(goal, "name").filter(|name| !js_trim(name).is_empty()).unwrap_or(id);
        out.push(problem(Some(id), None, format!("definition.steps.{id}"), format!("No step leads to the goal \"{name}\", so it never stops anyone. Move it after the steps it is to stop, or after the goal that already stands there.")));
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
            if has("html") && (channel != "email" || has("emailTemplateId")) {
                let message = if channel == "email" { "An email goes as its template or as its own HTML, not both; remove one." } else { "Only an email can be HTML; write the text in body." };
                out.push(problem(Some(&id), None, format!("{at}.html"), message));
            }
            let instead = match channel {
                "social-comment" => Some("a Send step cannot comment on a post; use the step Reply in comments (comment-reply)"),
                "call" => Some("a Send step cannot call; use a Call step (call)"),
                _ => None,
            };
            if let Some(instead) = instead.filter(|_| context.rollback != Some(true)) {
                out.push(problem(Some(&id), None, format!("{at}.channel"), format!("No account can send this: {instead}.")));
            }
            if channel == "email" {
                if !has("emailTemplateId") && body_blank && !has("html") {
                    out.push(problem(Some(&id), None, format!("{at}.body"), "An email step needs a template or a message; choose a template or write the email."));
                }
                if context.rollback != Some(true) && !has("emailTemplateId") && js_trim(ss(&step, "subject").unwrap_or("")).is_empty() {
                    out.push(problem(Some(&id), None, format!("{at}.subject"), "The email step has no subject; write the subject."));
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
        if kind == "assign" && arr_len(&step, "userIds") == 0 {
            let name = match ss(&step, "action") {
                Some("clear-owner") => None,
                Some("add-followers") => Some("Add followers"),
                Some("remove-followers") => Some("Remove followers"),
                _ => Some("Assign to user"),
            };
            if let Some(name) = name {
                out.push(problem(Some(&id), None, format!("{at}.userIds"), format!("The {name} step names no one; choose a User.")));
            }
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
        let unfinished = match (kind.as_str(), ss(&step, "action")) {
            ("affiliate", Some("record-sale")) if step.get("amount").is_none_or(Value::is_null) => Some((".amount", "names no sale amount; give the amount to record.")),
            ("affiliate", Some("refer")) if js_trim(ss(&step, "affiliateId").unwrap_or("")).is_empty() => Some((".affiliateId", "names no affiliate; choose who referred the Contact.")),
            ("affiliate", Some("update")) if step.get("status").is_none_or(Value::is_null) && ["coupon", "payoutEmail"].iter().all(|key| js_trim(ss(&step, key).unwrap_or("")).is_empty()) => {
                Some(("", "names nothing to change about the affiliate; give a status, a coupon or a payout email."))
            }
            ("comment-reply", _) if ["publicReply", "privateMessage"].iter().all(|key| js_trim(ss(&step, key).unwrap_or("")).is_empty()) => {
                Some(("", "has no reply; write the public reply or the private message."))
            }
            ("invoice", _) if ss(&step, "document") == Some("recurring-invoice") => Some((".document", "is a recurring invoice, which a workflow does not send yet; choose an invoice or an estimate.")),
            _ => None,
        };
        if let Some((field, words)) = unfinished.filter(|_| context.rollback != Some(true)) {
            out.push(problem(Some(&id), None, format!("{at}{field}"), format!("Step {id} {words}")));
        }
        if kind == "comment-reply" && !has_comment {
            out.push(problem(Some(&id), None, at.clone(), "A comment reply needs a comment trigger (social-comment.received) to reply to."));
        }
        if kind == "approval" && ss(&step, "about") == Some("post") && !has_post {
            out.push(problem(Some(&id), None, format!("{at}.about"), "An approval of a post needs a social post trigger (such as social-post.drafted) to hand it the post."));
        }
        let fixed = match kind.as_str() {
            "goal" => step.get("condition").and_then(|c| c.get("tag")).map(|tag| ("condition.tag", tag, "A goal waits for one tag")),
            "phone-menu" => step.get("transferTo").and_then(|to| to.get("option")).map(|option| ("transferTo.option", option, "A phone menu option is one of the menu's own")),
            _ => None,
        };
        if let Some((path, field, words)) = fixed.and_then(|(path, value, words)| Some((path, merge_fields(value).into_iter().next()?, words))).filter(|_| context.rollback != Some(true)) {
            out.push(problem(Some(&id), None, format!("{at}.{path}"), format!("{words}, so {{{{{field}}}}} is not filled in here; choose it by name.")));
        }
        if kind == "loop" {
            if let Some(over) = ss(&step, "over") {
                if only_merge_field(js_trim(over), WORKFLOW_FIELDS).is_none() && context.rollback != Some(true) {
                    let why = if js_trim(over).is_empty() { "names no list".to_owned() } else { format!("goes over the words \"{over}\", not over a list") };
                    out.push(problem(Some(&id), None, format!("{at}.over"), format!("The loop {why}; choose one field that holds a list, such as a step's list output or tags.")));
                }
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
        for (part, c) in tested_by(&step) {
            if !c.field.starts_with("trigger.") && !c.field.starts_with("steps.") {
                continue;
            }
            if let Some(why) = c.unjudgeable(&kinds) {
                out.push(problem(Some(&id), None, format!("{at}.{part}"), why));
            }
        }
        for outer in field_uses(if kind == "code" { &step["inputs"] } else { &step }).iter().filter(|u| u.whole[2..].contains("{{")) {
            out.push(problem(
                Some(&id),
                None,
                at.clone(),
                format!("{}}}}} has a field inside a field, so its text would come out broken. Put plain words after the |, or use one field.", outer.whole),
            ));
        }
        if let Some(untaken) = branch_id_problem(&step) {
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
    out.extend(crate::agent_tool::problems(definition));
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
            sr("fallbackTemplateId", "template", "a template"),
            srm("mediaFileIds", "other", "a media file"),
        ],
        "channel-window" => vec![sr("channelAccountId", "channel-account", "a Channel account")],
        "interactive" => vec![sr("channelAccountId", "channel-account", "a Channel account"), sr("fallbackTemplateId", "template", "a template")],
        "call" => vec![sr("channelAccountId", "channel-account", "a phone number")],
        "ai-call" => vec![sr("agentId", "other", "an AI agent"), sr("channelAccountId", "channel-account", "a phone number")],
        "voicemail-drop" => vec![sr("channelAccountId", "channel-account", "a phone number"), sr("recordingId", "other", "a voicemail recording")],
        "review-request" => vec![sr("sourceId", "other", "a review site"), sr("collectorId", "other", "a video collector")],
        "opportunity" | "find-opportunity" => vec![sr("pipelineId", "pipeline", "a pipeline"), sr("stageId", "other", "a pipeline stage")],
        "book-appointment" | "appointment-status" => vec![sr("calendarId", "calendar", "a Calendar")],
        "offer-access" => vec![sr("offerId", "other", "an Offer")],
        "goal" => vec![sr("productId", "other", "a Product"), sr("offerId", "other", "an Offer")],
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
        if let Some(offer) = step.get("event").and_then(|e| e.get("offerId")).and_then(Value::as_str) {
            out.push(reference(format!("{id}.event.offerId"), "other", Some(id), None, "an Offer", vec![json!("event"), json!("offerId")], offer));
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
            for (i, user) in step.get("assignee").and_then(|a| a.get("turns")).and_then(Value::as_array).into_iter().flatten().enumerate() {
                out.push(reference(format!("{id}.assignee.turns.{i}"), "user", Some(id), None, "an assignee", vec![json!("assignee"), json!("turns"), json!(i)], user.as_str().unwrap_or("")));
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

pub fn same_work(a: &Value, b: &Value) -> bool {
    ["triggers", "steps", "settings"].iter().all(|part| same(a.get(*part), b.get(*part)))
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

fn filled(source: &str, u: &MergeFieldUse, values: StepValues, as_data: bool) -> String {
    let mut spot = merge_spot_at(source, u.index);
    if as_data {
        spot.as_data = true;
    }
    let value = values(&u.field, Some(&spot));
    if blank(value.as_ref()) {
        return u.fallback.as_deref().map(|f| js_trim(f).to_owned()).unwrap_or_default();
    }
    said_once(source, u, &spot, text(value.as_ref()), &|field| values(field, Some(&spot)).map(|v| text(Some(&v))))
}

pub fn render(source: &str, values: StepValues, as_data: bool) -> String {
    fill_merge_fields_as(source, &said_by(values), MergeSpot { as_data, ..MergeSpot::default() }, WORKFLOW_FIELDS)
}

pub fn render_html(source: &str, values: StepValues) -> String {
    let said = said_by(values);
    let written = |field: &str, spot: &MergeSpot| {
        let words = escape_html(&said(field, spot)?);
        Some(if spot.is_raw() { words } else { words.replace("\r\n", "\n").replace('\n', "<br>") })
    };
    fill_merge_fields_as(source, &written, MergeSpot::default(), WORKFLOW_FIELDS)
}

fn said_by(values: StepValues<'_>) -> impl Fn(&str, &MergeSpot) -> Option<String> {
    move |field, spot| values(field, Some(spot)).map(|value| text(Some(&value)))
}

const WORDS: [&str; 11] = ["body", "subject", "previewText", "text", "html", "message", "variables", "publicReply", "privateMessage", "title", "description"];
pub const TEMPLATE_FIELDS: &str = "templateFields";
const TO_CUSTOMERS: [&str; 6] = ["conversations.send", "email.send", "send", "interactive", "comment-reply", "review-request"];
const TO_STAFF: [&str; 6] = ["notify", "task", "manual-action", "note", "approval", "post-approval"];
pub const REVIEW_LINK: &str = "link";

fn map_words(value: &mut Value, change: &mut dyn FnMut(&mut String)) {
    match value {
        Value::String(words) => change(words),
        Value::Array(items) => items.iter_mut().for_each(|item| map_words(item, change)),
        Value::Object(map) => map.values_mut().for_each(|item| map_words(item, change)),
        _ => {}
    }
}

pub struct Said {
    pub step: Value,
    pub without: Vec<String>,
}

pub fn words_of(step: &Value) -> Vec<Value> {
    let input = if kind_of(step) == "tool" { step.get("input").unwrap_or(&Value::Null) } else { step };
    let read = |key: &str, words: &Value| match words.as_str().filter(|_| key == "html") {
        Some(html) => json!(shown_words(html).unwrap_or_default()),
        None => words.clone(),
    };
    WORDS.iter().chain(&["choices"]).filter_map(|key| input.get(*key).map(|words| read(key, words))).collect()
}

fn says_to_customers(step: &Value) -> bool {
    let kind = kind_of(step);
    let called = if kind == "tool" { ss(step, "tool").unwrap_or("") } else { kind };
    let input = if kind == "tool" { step.get("input").unwrap_or(&Value::Null) } else { step };
    let to = ["address", "to"].iter().find_map(|key| input.get(*key)).and_then(Value::as_str).filter(|to| !js_trim(to).is_empty());
    TO_CUSTOMERS.contains(&called) && to.is_none_or(|to| !merge_field_uses(to, WORKFLOW_FIELDS).is_empty())
}

pub fn tells_customer(step: &Value) -> bool {
    let tool = kind_of(step) == "tool";
    let input = if tool { step.get("input").unwrap_or(&Value::Null) } else { step };
    let to = input.get("address").or_else(|| input.get("to").filter(|_| tool)).filter(|to| to.is_array() || to.as_str().is_some_and(|to| !js_trim(to).is_empty()));
    let theirs = |field: &String| ["contact.", "record.", "trigger."].iter().any(|of| field.starts_with(of));
    (says_to_customers(step) || reaches_contact(step)) && to.is_none_or(|to| merge_fields(to).iter().any(theirs))
}

pub fn step_to_say(step: &Value, values: StepValues) -> Result<Said, Vec<String>> {
    let kind = kind_of(step);
    let called = if kind == "tool" { ss(step, "tool").unwrap_or("") } else { kind };
    let to_customer = says_to_customers(step);
    let mut out = step.clone();
    let Some(input) = (if kind == "tool" { out.get_mut("input").and_then(Value::as_object_mut) } else { out.as_object_mut() }) else { return Ok(Said { step: out, without: Vec::new() }) };
    if !TO_CUSTOMERS.contains(&called) && !TO_STAFF.contains(&called) {
        return Ok(Said { step: out, without: Vec::new() });
    }
    let said = said_by(values);
    let known = |field: &str, spot: &MergeSpot| if called == "review-request" && field == REVIEW_LINK { Some(field.to_owned()) } else { said(field, spot) };
    let templated = input.contains_key("emailTemplateId");
    let approved = input.contains_key("templateId");
    let mut without: Vec<String> = Vec::new();
    let mut held = false;
    let mut no_subject = false;
    for (key, words) in input.iter_mut() {
        if !WORDS.contains(&key.as_str()) {
            continue;
        }
        map_words(words, &mut |words| {
            if to_customer {
                let whole = whole_sentences(words, &known, WORKFLOW_FIELDS, key == "html");
                if whole.without.is_empty() {
                    return;
                }
                no_subject |= key == "subject" && js_trim(&whole.text).is_empty();
                held |= (key == "variables" && approved) || (whole.held && !["subject", "previewText"].contains(&key.as_str()));
                without.extend(whole.without);
                *words = whole.text;
                return;
            }
            *words = replace_merge_fields(
                words,
                |u| if u.fallback.is_none() && contact_merge_field(&u.field).is_none_or(|f| f.key != "lastName") && said(&u.field, &MergeSpot::default()).is_none_or(|v| js_trim(&v).is_empty()) { no_value_words(&u.field) } else { u.whole.clone() },
                WORKFLOW_FIELDS,
            );
        });
    }
    without.sort();
    without.dedup();
    if held {
        return Err(without);
    }
    if no_subject {
        let body = ["body", "text"].iter().find_map(|key| input.get(*key)).and_then(Value::as_str).unwrap_or("");
        match first_said(body, WORKFLOW_FIELDS).filter(|_| !templated) {
            Some(first) => input.insert("subject".into(), json!(first)),
            None => input.shift_remove("subject"),
        };
    }
    Ok(Said { step: out, without })
}

pub fn fields_without_fallback(step: &Value) -> Vec<String> {
    let input = if kind_of(step) == "tool" { step.get("input").unwrap_or(&Value::Null) } else { step };
    let reached_by = if ss(input, "channel") == Some("email") || kind_of(step) == "tool" && ss(step, "tool") == Some("email.send") { "email" } else { "phone" };
    let own = |field: &String| field.strip_prefix("contact.").is_some_and(|key| ![reached_by, "id", "type"].contains(&key)) && !contact_name_field(field);
    said_without_fallback(step).into_iter().filter(own).collect()
}

pub fn said_without_fallback(step: &Value) -> Vec<String> {
    if !says_to_customers(step) {
        return Vec::new();
    }
    let input = if kind_of(step) == "tool" { step.get("input").unwrap_or(&Value::Null) } else { step };
    let mut words: Map<String, Value> = input.as_object().cloned().unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for (_, words) in words.iter_mut().filter(|(key, _)| WORDS.contains(&key.as_str()) || *key == TEMPLATE_FIELDS) {
        map_words(words, &mut |words| {
            for found in merge_field_uses(words, WORKFLOW_FIELDS).into_iter().filter(|u| u.fallback.is_none()) {
                if !out.contains(&found.field) {
                    out.push(found.field);
                }
            }
        });
    }
    out
}

const GROUP_TEXTS: [&str; 4] = ["body", "message", "subject", "previewText"];

fn of_the_run(u: &MergeFieldUse) -> bool {
    let name = js_trim(&u.field).to_lowercase();
    ["record.", "trigger.", "steps.", "enrollment."].iter().any(|own| name.starts_with(own))
}

pub fn render_input(tool: &str, input: &Value, values: StepValues) -> Value {
    if tool == GROUP_TOOL || tool.starts_with("email-campaigns.") {
        return render_for_group(input, values);
    }
    let mut out = render_deep(input, values);
    for key in ["fields", "value"] {
        if let Some(given) = input.get(key).filter(|_| key == "fields" || tool.starts_with("opportunities.")) {
            out[key] = render_fields(given, values);
        }
    }
    if let (SLACK_POST, Some(text)) = (tool, input.get("text")) {
        out["text"] = render_deep(text, &|field, spot| values(field, spot).map(|value| if slack_would_act_on(field) { shown_in_slack(value) } else { value }));
    }
    out
}

pub const SLACK_POST: &str = "slack.messages.post";

fn slack_would_act_on(field: &str) -> bool {
    let name = js_trim(field).to_lowercase();
    name != "trigger.text" && ["contact.", "record.", "trigger."].iter().any(|own| name.starts_with(own))
}

fn shown_in_slack(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")),
        Value::Array(items) => Value::Array(items.into_iter().map(shown_in_slack).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(key, value)| (key, shown_in_slack(value))).collect()),
        other => other,
    }
}

fn render_for_group(input: &Value, values: StepValues) -> Value {
    let Value::Object(map) = input else { return render_deep(input, values) };
    let part = |key: &str, value: &Value| match value {
        Value::String(source) if GROUP_TEXTS.contains(&key) && only_merge_field(source, WORKFLOW_FIELDS).is_none_or(|whole| !of_the_run(&whole)) => {
            Value::String(replace_merge_fields(source, |u| if of_the_run(u) { filled(source, u, values, false) } else { u.whole.clone() }, WORKFLOW_FIELDS))
        }
        _ => render_for_group(value, values),
    };
    Value::Object(map.iter().map(|(key, value)| (key.clone(), part(key, value))).collect())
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
                return said_once(source, u, &spot, text(value.as_ref()), &|field| values(field, Some(&spot)).map(|v| text(Some(&v))));
            }
            let r = format!("[website data {}]", quoted.len() + 1);
            quoted.push(format!("{r} {}: {}", u.field, stringify(&Value::String(text(value.as_ref())))));
            r
        },
        WORKFLOW_FIELDS,
    )
}

pub fn render_deep(value: &Value, values: StepValues) -> Value {
    rendered(value, values, false)
}

pub fn render_fields(value: &Value, values: StepValues) -> Value {
    rendered(value, values, true)
}

fn rendered(value: &Value, values: StepValues, for_fields: bool) -> Value {
    match value {
        Value::String(s) => {
            let whole = only_merge_field(s, WORKFLOW_FIELDS);
            if let Some(whole) = &whole {
                if !whole.field.is_empty() && (for_fields || whole.fallback.is_none()) {
                    let spot = MergeSpot { as_data: true, as_money: for_fields, ..MergeSpot::default() };
                    match (values(&whole.field, Some(&spot)), &whole.fallback) {
                        (Some(v), None) => return v,
                        (Some(v), _) if v.get("amountMicros").is_some() => return v,
                        (Some(v @ (Value::Array(_) | Value::Object(_))), Some(fallback)) => {
                            return match merge_text(&v, None).filter(|words| !words.is_empty()) {
                                Some(words) => Value::String(words),
                                None if v == json!([]) || v == json!({}) => Value::String(js_trim(fallback).to_owned()),
                                None => v,
                            };
                        }
                        _ => {}
                    }
                }
            }
            Value::String(render(s, values, whole.is_some()))
        }
        Value::Array(items) => Value::Array(items.iter().map(|v| rendered(v, values, for_fields)).collect()),
        Value::Object(map) => {
            let micros = |name: &str, spot: Option<&MergeSpot>| values(name, Some(&MergeSpot { as_money: true, ..spot.copied().unwrap_or_default() })).map(|v| v.get("amountMicros").cloned().unwrap_or(v));
            Value::Object(map.iter().map(|(k, v)| (k.clone(), if k == "amountMicros" { rendered(v, &micros, for_fields) } else { rendered(v, values, for_fields) })).collect())
        }
        other => other.clone(),
    }
}

static OF_KIND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\{\{\s*)([a-z]+)\.").expect("field of a kind"));

pub fn own_fields(value: Value, kind: Option<&str>) -> Value {
    let Some(kind) = kind.filter(|kind| *kind != "contact") else { return value };
    match value {
        Value::String(text) if text.contains("{{") => {
            Value::String(OF_KIND.replace_all(&text, |found: &regex::Captures| if &found[2] == kind { format!("{}record.", &found[1]) } else { found[0].to_owned() }).into_owned())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(|item| own_fields(item, Some(kind))).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(key, item)| (key, own_fields(item, Some(kind)))).collect()),
        other => other,
    }
}

pub async fn with_template_fields(ctx: &Ctx, step: &Value, version: Option<&Value>, kind: Option<&str>) -> Result<Value, Error> {
    let mut step = step.clone();
    let template = ss(&step, "emailTemplateId").filter(|id| !id.is_empty() && kind_of(&step) == "send" && ss(&step, "channel") == Some("email") && step["disabled"] != true);
    let Some(id) = template else { return Ok(step) };
    let mut ask = json!({ "id": id });
    if let Some(version) = version.filter(|v| v.is_number()) {
        ask["version"] = version.clone();
    }
    let CallResult::Ok { data, .. } = ctx.tools().call("email-templates.get", ask).await? else { return Ok(step) };
    let set: Vec<String> = step["variables"].as_object().into_iter().flatten().map(|(name, _)| canonical_merge_field(name)).collect();
    let mut fields = Map::new();
    for written in data["mergeFields"].as_array().into_iter().flatten() {
        let read = own_fields(written.clone(), kind);
        let (Some(named), Some(field)) = (merge_fields(written).pop(), merge_fields(&read).pop()) else { continue };
        if set.contains(&canonical_merge_field(&named)) {
            continue;
        }
        if of_a_run(&field) || field.starts_with("record.") {
            let bare = fields.get(&named).and_then(Value::as_str).is_some_and(|kept| field_uses(&json!(kept)).iter().any(|u| u.fallback.is_none()));
            if !bare {
                fields.insert(named, read);
            }
        }
    }
    if !fields.is_empty() {
        step[TEMPLATE_FIELDS] = Value::Object(fields);
    }
    Ok(step)
}

pub fn template_values(step: &Value, values: StepValues, untrusted: impl Fn(&str) -> bool, of_contact: impl Fn(&str) -> bool) -> Option<Value> {
    let fields = step.get(TEMPLATE_FIELDS)?.as_object()?;
    let filled: Map<String, Value> = fields.iter().filter_map(|(named, read)| {
        let field = merge_fields(read).pop().filter(|_| !(named.starts_with("record.") && of_contact(named)))?;
        let say = |spot: MergeSpot| values(&field, Some(&spot)).map(|value| text(Some(&value))).unwrap_or_default();
        let linked = MergeSpot { in_link: true, ..MergeSpot::default() };
        Some((named.clone(), json!({ "said": say(MergeSpot::default()), "linked": say(linked), "queried": say(MergeSpot { in_query: true, ..linked }), "address": if untrusted(&field) { String::new() } else { say(MergeSpot::default()) } })))
    }).collect();
    Some(Value::Object(filled))
}

fn field_uses(value: &Value) -> Vec<MergeFieldUse> {
    match value {
        Value::String(s) => merge_field_uses(s, WORKFLOW_FIELDS),
        Value::Array(items) => items.iter().flat_map(field_uses).collect(),
        Value::Object(map) => map.values().flat_map(field_uses).collect(),
        _ => Vec::new(),
    }
}

pub fn merge_fields(value: &Value) -> Vec<String> {
    field_uses(value).into_iter().map(|u| u.field).collect()
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::LazyLock;

use madops_base::indexmap::IndexMap;
use madops_base::json::js_number;
use madops_base::record::contact_answers::{ADDRESS_TARGET, Mappable, mapping_problem, number_value};
use madops_base::shared::form_fields::{Condition, FieldPayment, FormField, any_answer, condition, pattern_problem};
use madops_base::shared::js;
use madops_base::z::{self, Schema};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::format::Problem;
pub use madops_base::json::str_of as text_of;

pub const FORM_KINDS: [&str; 3] = ["form", "survey", "quiz"];

pub fn slide() -> Schema {
    z::object([("id", z::string()), ("jumpTo", z::array(z::object([("when", condition().nullable()), ("slide", z::string())])))])
}

fn next_page() -> Schema {
    z::string().max(2000).regex(r#"^(https:\/\/|\/)[^\s"'<>]*$"#, Some("An address starting with https:// or a page of the site starting with /."))
}

pub fn after() -> Schema {
    z::union(vec![z::object([("message", z::string().trim().min(1).max(1000))]).strict(), z::object([("url", next_page())]).strict()])
        .describe("What a person sees once the form is sent: words of thanks, or the page or Calendar they go on to. null says a plain thank-you. A funnel's next step and a quiz's result come first.")
}

pub fn score_range() -> Schema {
    z::object([
        ("from", z::number()),
        ("to", z::number()),
        ("result", z::string()),
        ("title", z::string().trim().max(80).optional()),
        ("colour", z::string().regex("^#[0-9a-fA-F]{6}$", Some("A colour such as #16a34a.")).optional()),
        (
            "button",
            z::object([
                ("text", z::string().trim().min(1).max(60)),
                ("url", next_page()),
            ])
            .optional(),
        ),
    ])
}

pub fn scoring() -> Schema {
    z::object([
        ("mode", z::enumeration(&["points", "right-wrong", "category"])),
        ("ranges", z::array(score_range())),
        ("categories", z::array(z::string())),
        ("saveTo", z::string().nullable()),
    ])
}

fn web_file() -> Schema {
    z::string().max(2000).regex(r#"^https:\/\/[^\s"'()\\<>]+$"#, Some("An address starting with https://, with no spaces, quotes or brackets."))
}

pub fn form_design() -> Schema {
    z::object([
        ("layout", z::enumeration(&["one-page", "one-at-a-time"]).optional()),
        ("title", z::string().trim().max(200).nullable().optional()),
        ("intro", z::string().max(2000).optional()),
        ("logo", web_file().optional()),
        ("cover", web_file().optional()),
        ("background", web_file().optional()),
        ("width", z::number().int().min(320).max(1200).optional()),
        ("card", z::boolean().optional()),
        ("columns", z::union(vec![z::literal(json!(1)), z::literal(json!(2))]).optional()),
        ("inputStyle", z::enumeration(&["box", "line"]).optional()),
        ("labels", z::enumeration(&["top", "left", "hidden"]).optional()),
        ("spacing", z::number().int().min(4).max(80).optional()),
        ("tokens", z::record(z::string(), z::string().max(200)).optional()),
        (
            "fonts",
            z::array(z::object([
                ("family", z::string().regex("^[A-Za-z0-9][A-Za-z0-9 -]{0,59}$", Some("A font family is letters, digits, spaces and hyphens."))),
                ("url", web_file()),
                ("weight", z::string().regex("^[1-9]00(?: [1-9]00)?$", Some("A weight such as 400, or a range such as 100 900.")).optional()),
                ("style", z::enumeration(&["normal", "italic"]).optional()),
            ]))
            .max(8)
            .optional(),
        ),
    ])
}

pub fn empty_definition() -> Value {
    json!({
        "fields": [],
        "notify": [],
        "notifyChosen": false,
        "emailTo": [],
        "contactless": false,
        "paymentAccountId": null,
        "themeId": null,
        "css": "",
        "opensAt": null,
        "closesAt": null,
        "closedMessage": null,
        "slides": [],
        "scoring": null,
        "dismissed": []
    })
}

const DELIVERY: [(&str, &str); 5] = [("name", "text"), ("phone", "phone"), ("address", "address"), ("day", "date"), ("note", "text")];

pub fn delivery_part(target: &str) -> Option<&str> {
    target.strip_prefix("delivery.").filter(|part| DELIVERY.iter().any(|(known, _)| known == part))
}

pub fn field_values(definition: &Value) -> &[Value] {
    definition.get("fields").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

pub fn fields_of(definition: &Value) -> Vec<FormField> {
    field_values(definition).iter().filter_map(|f| serde_json::from_value(f.clone()).ok()).collect()
}

pub fn slides_of(definition: &Value) -> &[Value] {
    definition.get("slides").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

pub fn map_to(field: &FormField) -> Option<&str> {
    field.map_to.as_ref().and_then(Option::as_deref)
}

pub fn js_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => js_number(n.as_f64().unwrap_or(0.0)),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items.iter().map(|v| if v.is_null() { String::new() } else { js_text(Some(v)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

pub fn math_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let floor = x.floor();
    if x - floor >= 0.5 { floor + 1.0 } else { floor }
}

#[derive(Clone, Debug)]
enum Token {
    Num(f64),
    Name(String),
    Op(char),
}

fn tokens(formula: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = formula.chars().collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at..].iter().all(|c| js::is_space(*c)) {
            break;
        }
        while at < chars.len() && js::is_space(chars[at]) {
            at += 1;
        }
        let c = *chars.get(at)?;
        if c.is_ascii_digit() {
            let start = at;
            while at < chars.len() && chars[at].is_ascii_digit() {
                at += 1;
            }
            if at + 1 < chars.len() && chars[at] == '.' && chars[at + 1].is_ascii_digit() {
                at += 1;
                while at < chars.len() && chars[at].is_ascii_digit() {
                    at += 1;
                }
            }
            let text: String = chars[start..at].iter().collect();
            out.push(Token::Num(text.parse().ok()?));
        } else if c.is_ascii_alphabetic() {
            let start = at;
            at += 1;
            while at < chars.len() && (chars[at].is_ascii_alphanumeric() || chars[at] == '_' || chars[at] == '-') {
                at += 1;
            }
            out.push(Token::Name(chars[start..at].iter().collect()));
        } else if "+-*/()".contains(c) {
            out.push(Token::Op(c));
            at += 1;
        } else {
            return None;
        }
    }
    Some(out)
}

struct Eval<'a> {
    list: &'a [Token],
    at: usize,
    value: &'a dyn Fn(&str) -> f64,
}

impl Eval<'_> {
    fn expr(&mut self) -> Option<f64> {
        let mut left = self.term()?;
        while let Some(Token::Op(op @ ('+' | '-'))) = self.list.get(self.at) {
            let op = *op;
            self.at += 1;
            let right = self.term()?;
            left = if op == '+' { left + right } else { left - right };
        }
        Some(left)
    }

    fn term(&mut self) -> Option<f64> {
        let mut left = self.factor()?;
        while let Some(Token::Op(op @ ('*' | '/'))) = self.list.get(self.at) {
            let op = *op;
            self.at += 1;
            let right = self.factor()?;
            left = if op == '*' {
                left * right
            } else if right == 0.0 {
                0.0
            } else {
                left / right
            };
        }
        Some(left)
    }

    fn factor(&mut self) -> Option<f64> {
        let token = self.list.get(self.at)?.clone();
        self.at += 1;
        match token {
            Token::Num(n) => Some(n),
            Token::Name(name) => Some((self.value)(&name)),
            Token::Op('(') => {
                let inner = self.expr()?;
                let closed = matches!(self.list.get(self.at), Some(Token::Op(')')));
                self.at += 1;
                closed.then_some(inner)
            }
            Token::Op('-') => Some(-self.factor()?),
            Token::Op(_) => None,
        }
    }
}

fn evaluate(list: &[Token], value: &dyn Fn(&str) -> f64) -> Option<f64> {
    let mut run = Eval { list, at: 0, value };
    let result = run.expr()?;
    (run.at == list.len()).then_some(result)
}

pub fn formula_names(formula: &str) -> Option<Vec<String>> {
    let list = tokens(formula)?;
    evaluate(&list, &|_| 1.0)?;
    Some(list.into_iter().filter_map(|t| if let Token::Name(n) = t { Some(n) } else { None }).collect())
}

pub fn calculate(formula: &str, answers: &Map<String, Value>) -> Option<f64> {
    let list = tokens(formula)?;
    let value = |name: &str| {
        let n = match answers.get(name) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::String(s)) if !js::trim(s).is_empty() => js::number(s),
            _ => 0.0,
        };
        if n.is_finite() { n } else { 0.0 }
    };
    let result = evaluate(&list, &value)?;
    result.is_finite().then(|| math_round(result * 1e6) / 1e6)
}

pub struct DefinitionCheck {
    pub mappable: Mappable,
    pub kept: Option<(HashSet<String>, Option<String>)>,
}

pub fn kept_mapping(field: &FormField) -> String {
    format!("{}\u{0}{}\u{0}{}", field.key, map_to(field).unwrap_or(""), field.kind == "file")
}

static CONSENT_PURPOSE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(marketing|informational:[a-z0-9-]+)$").expect("consent purpose"));

fn truthy_text(text: Option<&str>) -> bool {
    text.is_some_and(|t| !t.is_empty())
}

fn conditions<'a>(field: &'a FormField, fields: &'a [FormField]) -> Vec<&'a Condition> {
    let mut out: Vec<&Condition> = Vec::new();
    let mut next = field.show_when.as_ref();
    while let Some(c) = next.filter(|c| !out.contains(c)) {
        out.push(c);
        next = fields.iter().find(|f| f.key == c.field).and_then(|f| f.show_when.as_ref());
    }
    out
}

fn never_together(a: &FormField, b: &FormField, fields: &[FormField]) -> bool {
    let one_answer = |key: &str| fields.iter().any(|f| f.key == key && (f.kind != "checkbox" || f.options.is_none()));
    let other = conditions(b, fields);
    conditions(a, fields).iter().any(|x| other.iter().any(|y| x.field == y.field && one_answer(&x.field) && !any_answer(&x.equals, &y.equals)))
}

fn clashes(fields: &[FormField]) -> IndexMap<&str, Vec<usize>> {
    let mut by_target: IndexMap<&str, Vec<usize>> = IndexMap::new();
    for (i, field) in fields.iter().enumerate() {
        if let Some(target) = map_to(field).filter(|t| !t.is_empty()) {
            by_target.entry(target).or_default().push(i);
        }
    }
    for at in by_target.values_mut() {
        let all = at.clone();
        at.retain(|i| all.iter().any(|j| i != j && !never_together(&fields[*i], &fields[*j], fields)));
    }
    by_target.retain(|_, at| !at.is_empty());
    by_target
}

fn one_field(fields: &[FormField], clash: &[usize]) -> String {
    let labels: Vec<&str> = clash.iter().map(|i| fields[*i].label.as_str()).collect();
    format!("{} save to the same field. Give each its own, or show only one of them at a time.", labels.join(" and "))
}

pub fn definition_problems(definition: &Value, check: &DefinitionCheck) -> Vec<Problem> {
    let mut problems = Vec::new();
    let fields = fields_of(definition);
    let contactless = definition.get("contactless") == Some(&Value::Bool(true));
    let mut keys: Vec<String> = Vec::new();
    let first_terms = fields.iter().position(|f| f.terms == Some(true));
    for (i, field) in fields.iter().enumerate() {
        let at = format!("fields.{i}");
        if keys.contains(&field.key) {
            problems.push(Problem::new(format!("{at}.key"), format!("Two fields have the key \"{}\".", field.key)));
        } else {
            keys.push(field.key.clone());
        }
        if let Some(target) = map_to(field).filter(|t| !t.is_empty()) {
            let kept = check.kept.as_ref().is_some_and(|(mappings, _)| mappings.contains(&kept_mapping(field)));
            if let Some((part, kind)) = DELIVERY.iter().find(|(part, _)| Some(*part) == delivery_part(target)) {
                if field.kind != *kind {
                    problems.push(Problem::new(format!("{at}.mapTo"), format!("delivery.{part} is filled by a {kind} question; {} is not one.", field.label)));
                }
            } else if let Some(why) = mapping_problem(field, target, &check.mappable).filter(|_| !kept) {
                problems.push(Problem::new(format!("{at}.mapTo"), why));
            }
        }
        if let Some(consent) = &field.consent
            && !CONSENT_PURPOSE.is_match(&consent.purpose)
        {
            problems.push(Problem::new(
                format!("{at}.consent.purpose"),
                format!(
                    "{}'s purpose \"{}\" is not one consent is kept for: use marketing, or informational: with what it is about in lower-case words joined by hyphens (informational:appointments).",
                    field.label, consent.purpose
                ),
            ));
        }
        if let Some(bad) = field.pattern.as_deref().and_then(pattern_problem) {
            problems.push(Problem::new(format!("{at}.pattern"), bad));
        }
        if (field.kind == "choice" || field.kind == "checkbox") && field.options.as_ref().is_some_and(Vec::is_empty) {
            problems.push(Problem::new(format!("{at}.options"), format!("{} needs at least one option.", field.label)));
        }
        if field.terms == Some(true) && (field.kind != "checkbox" || field.options.is_some()) {
            problems.push(Problem::new(format!("{at}.terms"), format!("Only a single checkbox can be the form's terms; {} is not one.", field.label)));
        }
        if field.terms == Some(true) && first_terms != Some(i) {
            problems.push(Problem::new(format!("{at}.terms"), "A form has one terms checkbox."));
        }
        if field.kind == "content" {
            if js::trim(field.text.as_deref().unwrap_or("")).is_empty() && js::trim(field.html.as_deref().unwrap_or("")).is_empty() {
                problems.push(Problem::new(format!("{at}.text"), format!("{} needs its words (text) or its HTML (html).", field.label)));
            }
            if truthy_text(map_to(field)) || field.required == Some(true) || field.options.is_some() {
                problems.push(Problem::new(at.clone(), format!("{} is a content block: it takes no answer, so it maps to nothing, is never required and has no options.", field.label)));
            }
        } else if field.text.is_some() || field.html.is_some() {
            problems.push(Problem::new(format!("{at}.html"), format!("Only a content block takes text or html; {} is a {} field.", field.label, field.kind)));
        }
        if field.kind == "calculated" && field.formula.as_deref().and_then(formula_names).is_none() {
            problems.push(Problem::new(format!("{at}.formula"), format!("{} needs a calculation such as \"Quantity * 10\", over numbers and other fields.", field.label)));
        }
        if field.kind == "consent" {
            if field.consent.is_none() {
                problems.push(Problem::new(format!("{at}.consent"), format!("{} needs its Channel, Purpose and wording.", field.label)));
            }
            if contactless {
                problems.push(Problem::new("contactless", "A contactless form cannot collect consent: it keeps no Contact to hold it."));
            }
        }
        if field.payment.as_ref().is_some_and(|p| p.extra.is_some() && p.price_ids.as_ref().is_none_or(Vec::is_empty)) {
            problems.push(Problem::new(format!("{at}.payment.extra"), format!("{} offers an extra with nothing to buy it with: choose what it sells first.", field.label)));
        }
        if field.kind == "payment" && contactless {
            problems.push(Problem::new("contactless", "A contactless form cannot take payment: it keeps no Contact to pay."));
        }
        if field.verify == Some(true) && map_to(field).and_then(delivery_part).is_some() {
            problems.push(Problem::new(format!("{at}.verify"), format!("A code proves the phone of who sends the form, and {} is the recipient's.", field.label)));
        }
        if field.verify == Some(true) && field.kind == "phone" && contactless {
            problems.push(Problem::new("contactless", "A contactless form cannot check a phone by SMS: it keeps no Contact to text the code to."));
        }
    }
    for clash in clashes(&fields).values() {
        for i in clash {
            problems.push(Problem::new(format!("fields.{i}.mapTo"), one_field(&fields, clash)));
        }
    }
    for (i, field) in fields.iter().enumerate() {
        for (rule, c) in [("showWhen", &field.show_when), ("requiredWhen", &field.required_when)] {
            if let Some(c) = c
                && !keys.contains(&c.field)
            {
                problems.push(Problem::new(format!("fields.{i}.{rule}.field"), format!("{}'s condition names \"{}\", which is not a field of this form.", field.label, c.field)));
            }
        }
    }
    if let Some(save_to) = definition.get("scoring").and_then(|s| s.get("saveTo")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let kept = check.kept.as_ref().is_some_and(|(_, kept)| kept.as_deref() == Some(save_to));
        if (!check.mappable.text.contains(save_to) || save_to == ADDRESS_TARGET) && !kept {
            problems.push(Problem::new("scoring.saveTo", format!("There is no field \"{save_to}\" to save the result to.")));
        }
    }
    let slides = slides_of(definition);
    let ids: Vec<&str> = slides.iter().map(|s| text_of(s, "id").unwrap_or("")).collect();
    for (i, slide) in slides.iter().enumerate() {
        let jumps = slide.get("jumpTo").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        for (j, jump) in jumps.iter().enumerate() {
            let to_id = text_of(jump, "slide").unwrap_or("");
            match ids.iter().position(|id| *id == to_id) {
                None => problems.push(Problem::new(format!("slides.{i}.jumpTo.{j}.slide"), format!("There is no slide \"{to_id}\"."))),
                Some(to) if to <= i => {
                    let from = text_of(slide, "id").unwrap_or("");
                    problems.push(Problem::new("slides", format!("Slide {from} jumps back to slide {to_id}, which makes a loop between slides {to_id} and {from}.")));
                }
                Some(_) => {}
            }
        }
    }
    problems
}

pub fn warnings(definition: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let fields = fields_of(definition);
    for field in &fields {
        let Some(c) = &field.show_when else { continue };
        let Some(parent) = fields.iter().find(|f| f.key == c.field) else { continue };
        let options: Option<Vec<Value>> = if parent.kind == "checkbox" && parent.options.is_none() {
            Some(vec![json!(true), json!(false)])
        } else {
            parent.options.as_ref().map(|o| o.iter().map(|s| json!(s)).collect())
        };
        let never = c.field == field.key || options.as_ref().is_some_and(|o| !o.iter().any(|o| any_answer(o, &c.equals)));
        if c.equals == json!([]) || c.equals == json!("") {
            out.push(json!({ "field": field.key, "message": format!("{} will never show: choose the answer to {} it shows for.", field.label, parent.label) }));
        } else if never {
            let wanted: Vec<String> = c.equals.as_array().map_or(std::slice::from_ref(&c.equals), Vec::as_slice).iter().map(|w| js_text(Some(w))).collect();
            out.push(json!({ "field": field.key, "message": format!("{} will never show: {} has no answer \"{}\".", field.label, parent.label, wanted.join("\" or \"")) }));
        }
    }
    out
}

fn range_gaps(scoring: &Value) -> Vec<String> {
    let mut ranges: Vec<&Value> = scoring.get("ranges").and_then(Value::as_array).map(|r| r.iter().collect()).unwrap_or_default();
    let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    ranges.sort_by(|a, b| {
        let d = num(a, "from") - num(b, "from");
        if d < 0.0 {
            std::cmp::Ordering::Less
        } else if d > 0.0 {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    let mut gaps = Vec::new();
    for pair in ranges.windows(2) {
        let (before, next) = (pair[0], pair[1]);
        if num(next, "from") > num(before, "to") + 1.0 {
            gaps.push(format!("{} to {}", js_number(num(before, "to") + 1.0), js_number(num(next, "from") - 1.0)));
        }
    }
    gaps
}

fn dismissed(definition: &Value, id: &str) -> bool {
    definition.get("dismissed").and_then(Value::as_array).is_some_and(|d| d.iter().any(|v| v.as_str() == Some(id)))
}

pub fn form_checks(definition: &Value, kind: &str, form_id: &str, sending_number: Option<bool>) -> Vec<Value> {
    let mut out = Vec::new();
    let fix = |what: &str| format!("/sites/forms/{form_id}#{what}");
    let fields = fields_of(definition);
    for (target, clash) in clashes(&fields) {
        out.push(json!({ "id": format!("two-fields-{target}"), "level": "error", "message": one_field(&fields, &clash), "fix": fix("fields"), "dismissed": false }));
    }
    let contactless = definition.get("contactless") == Some(&Value::Bool(true));
    if fields.iter().any(|f| f.kind == "payment") && definition.get("paymentAccountId").is_none_or(Value::is_null) {
        out.push(json!({ "id": "payment-account", "level": "error", "message": "A payment field needs a Payment account to take the money: choose one.", "fix": fix("settings/payment-account"), "dismissed": false }));
    }
    let prices: Vec<&FormField> = fields.iter().filter(|f| f.kind == "payment").collect();
    for field in prices.iter().filter(|f| !f.payment.as_ref().is_some_and(FieldPayment::charges)) {
        let id = format!("payment-price-{}", field.key);
        let free = field.payment.as_ref().is_some_and(|p| p.amount.is_some());
        out.push(json!({
            "id": id,
            "level": if free { "recommendation" } else { "error" },
            "message": format!("{} has no price, so nothing is charged for it: set its price.", field.label),
            "fix": fix("fields"),
            "dismissed": free && dismissed(definition, &id)
        }));
    }
    let sells = prices.iter().any(|f| f.payment.as_ref().is_some_and(|p| p.charges() && p.donation.is_none()));
    if sells && !prices.iter().any(|f| f.required == Some(true) || f.required_when.is_some()) {
        out.push(json!({
            "id": "payment-optional",
            "level": "recommendation",
            "message": "This form can be sent without paying: mark a price as required if everyone must pay.",
            "fix": fix("fields"),
            "dismissed": dismissed(definition, "payment-optional")
        }));
    }
    if kind == "quiz" {
        if !fields.iter().any(|f| f.scoring.is_some()) {
            out.push(json!({ "id": "quiz-scoring", "level": "error", "message": "A quiz needs answers that score: give the answers of at least one question points.", "fix": fix("fields"), "dismissed": false }));
        } else if let Some(scoring) = definition.get("scoring").filter(|s| !s.is_null()) {
            for gap in range_gaps(scoring) {
                out.push(json!({ "id": format!("range-gap-{gap}"), "level": "error", "message": format!("The results leave a gap from {gap}: a score there has no result."), "fix": fix("scoring"), "dismissed": false }));
            }
        }
    }
    let reachable = !contactless && fields.iter().any(|f| matches!(map_to(f), Some("contact.email" | "contact.phone")));
    let told = definition["notifyChosen"] == false || ["notify", "emailTo"].iter().any(|key| definition.get(key).and_then(Value::as_array).is_some_and(|list| !list.is_empty()));
    if !reachable && !told {
        let (message, at) = if contactless {
            ("This form keeps no Contact and tells nobody, so its answers wait unseen in Submissions: choose who to tell, or an address to email the answers to, in Settings.", "settings/notify")
        } else {
            ("This form makes no Contact you can reach and tells nobody, so its answers wait unseen in Submissions: set an Email or Phone field to save to the Contact, and choose who to tell in Settings.", "fields")
        };
        out.push(json!({ "id": "answers-unseen", "level": "recommendation", "message": message, "fix": fix(at), "dismissed": dismissed(definition, "answers-unseen") }));
    } else if !reachable && !contactless {
        out.push(json!({
            "id": "no-contact-field",
            "level": "recommendation",
            "message": "This form makes no Contact you can reach: no field saves to the Contact's email or phone. Set an Email or Phone field to save to the Contact.",
            "fix": fix("fields"),
            "dismissed": dismissed(definition, "no-contact-field")
        }));
    }
    let phone = fields.iter().any(|f| f.kind == "phone");
    let sms_consent = fields.iter().any(|f| f.kind == "consent" && f.consent.as_ref().is_some_and(|c| c.channel == "sms" && c.purpose != "informational:ad-tracking"));
    if phone && !sms_consent && !contactless {
        out.push(json!({
            "id": "sms-consent",
            "level": "recommendation",
            "message": "This form asks for a phone but no SMS consent: add a consent field so you may text people who ask.",
            "fix": fix("add/consent-sms"),
            "dismissed": dismissed(definition, "sms-consent")
        }));
    }
    if sending_number == Some(false) && !contactless && fields.iter().any(|f| f.kind == "phone" && f.verify == Some(true)) {
        out.push(json!({
            "id": "sms-number",
            "level": "recommendation",
            "message": "This form checks phones with a code by SMS, but the Sub-account has no number to text from, so no code goes out: buy or connect a number.",
            "fix": "/settings/phone-numbers",
            "dismissed": dismissed(definition, "sms-number")
        }));
    }
    out
}

fn former_name<'a>(wording: &str, business_name: Option<&str>, saved_under: Option<&'a str>) -> Option<&'a str> {
    let (name, old) = (business_name?, saved_under.filter(|old| !old.is_empty())?);
    (wording.contains(old) && !js::to_lower(wording).contains(&js::to_lower(name))).then_some(old)
}

pub fn consent_problem(field: &FormField, business_name: Option<&str>, saved_under: Option<&str>) -> Option<String> {
    if field.kind != "consent" {
        return None;
    }
    let consent = field.consent.as_ref()?;
    let wording = js::trim(&consent.wording);
    if wording.is_empty() {
        return Some(format!("{} has no consent wording.", field.label));
    }
    let old = former_name(wording, business_name, saved_under)?;
    Some(format!("{}'s wording still says {old}; the business is called {} now.", field.label, business_name?))
}

fn channel_words(channel: &str) -> &'static str {
    match channel {
        "sms" => "text",
        "email" => "email",
        "whatsapp" => "message on WhatsApp",
        "call" => "call",
        _ => "contact",
    }
}

pub fn fresh_wording(field: &FormField, business_name: &str, old_name: Option<&str>) -> String {
    let Some(consent) = &field.consent else { return String::new() };
    let wording = js::trim(&consent.wording);
    if wording.is_empty() {
        return format!("Yes, {business_name} may {} me about {}.", channel_words(&consent.channel), consent.purpose);
    }
    former_name(wording, Some(business_name), old_name).map_or_else(|| wording.to_owned(), |old| wording.replace(old, business_name))
}

pub fn saved_under(definition: &Value) -> Option<&str> {
    definition.get("consentBusiness").and_then(Value::as_str)
}

pub fn with_fresh_consent(definition: &Value, business_name: &str) -> Value {
    let fields = fields_of(definition);
    let old = saved_under(definition);
    if !fields.iter().any(|f| consent_problem(f, Some(business_name), old).is_some()) {
        return definition.clone();
    }
    let raw = field_values(definition);
    let next_fields: Vec<Value> = raw
        .iter()
        .zip(fields.iter())
        .map(|(value, f)| {
            if consent_problem(f, Some(business_name), old).is_some() && f.consent.is_some() {
                let mut next = value.clone();
                next["consent"]["wording"] = json!(fresh_wording(f, business_name, old));
                next
            } else {
                value.clone()
            }
        })
        .collect();
    let mut next = definition.clone();
    next["fields"] = Value::Array(next_fields);
    next["consentBusiness"] = json!(business_name);
    next
}

fn max_points(fields: &[FormField]) -> f64 {
    let mut most = 0.0;
    for field in fields {
        let points: Vec<f64> = field.scoring.as_ref().map(|s| s.values().filter_map(Value::as_f64).collect()).unwrap_or_default();
        if points.is_empty() {
            continue;
        }
        most += if field.kind == "checkbox" { points.iter().filter(|p| **p > 0.0).sum::<f64>() } else { points.iter().fold(0.0_f64, |a, b| a.max(*b)) };
    }
    most
}

pub fn score(definition: &Value, answers: &Map<String, Value>) -> Value {
    let fields = fields_of(definition);
    let scoring = definition.get("scoring").filter(|s| !s.is_null()).cloned().unwrap_or_else(|| json!({ "mode": "points", "ranges": [], "categories": [], "saveTo": null }));
    if scoring.get("mode").and_then(Value::as_str) == Some("category") {
        let mut counts: Vec<(String, i64)> = Vec::new();
        for field in &fields {
            let picked = match answers.get(&field.key) {
                Some(Value::String(answer)) => field.scoring.as_ref().and_then(|s| s.get(answer)),
                _ => None,
            };
            if let Some(Value::String(category)) = picked {
                match counts.iter_mut().find(|(c, _)| c == category) {
                    Some(entry) => entry.1 += 1,
                    None => counts.push((category.clone(), 1)),
                }
            }
        }
        let mut best: Option<String> = None;
        let mut most = 0;
        for category in scoring.get("categories").and_then(Value::as_array).map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str) {
            let n = counts.iter().find(|(c, _)| c == category).map_or(0, |(_, n)| *n);
            if n > most {
                best = Some(category.to_owned());
                most = n;
            }
        }
        return json!({ "score": null, "category": best, "message": best.clone().unwrap_or_default() });
    }
    let mut total = 0.0;
    for field in &fields {
        let values: Vec<Value> = match answers.get(&field.key) {
            Some(Value::Array(items)) => items.clone(),
            Some(other) => vec![other.clone()],
            None => vec![Value::Null],
        };
        for value in values {
            if let Value::String(text) = value
                && let Some(points) = field.scoring.as_ref().and_then(|s| s.get(&text)).and_then(Value::as_f64)
            {
                total += points;
            }
        }
    }
    let ranges = scoring.get("ranges").and_then(Value::as_array).cloned().unwrap_or_default();
    let range = ranges.iter().find(|r| {
        let from = r.get("from").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let to = r.get("to").and_then(Value::as_f64).unwrap_or(f64::NAN);
        total >= from && total <= to
    });
    let message = match range {
        Some(r) => r.get("result").cloned().unwrap_or(json!("")),
        None if ranges.is_empty() => json!(format!("Your score: {}.", js_number(total))),
        None => json!(""),
    };
    let pick = |key: &str| range.and_then(|r| r.get(key)).cloned().unwrap_or(Value::Null);
    json!({
        "score": number_value(total),
        "category": null,
        "message": message,
        "max": number_value(max_points(&fields)),
        "title": pick("title"),
        "colour": pick("colour"),
        "button": pick("button")
    })
}


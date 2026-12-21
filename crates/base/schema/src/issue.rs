// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::js::{Opt, number_string, value_string};
use serde_json::{Map, Value};
use std::fmt;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathItem {
    Key(String),
    Index(usize),
}

impl fmt::Display for PathItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathItem::Key(k) => f.write_str(k),
            PathItem::Index(i) => write!(f, "{i}"),
        }
    }
}

impl From<&str> for PathItem {
    fn from(key: &str) -> Self {
        PathItem::Key(key.into())
    }
}

impl From<String> for PathItem {
    fn from(key: String) -> Self {
        PathItem::Key(key)
    }
}

impl From<usize> for PathItem {
    fn from(index: usize) -> Self {
        PathItem::Index(index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Given {
    Undefined,
    Null,
    Bool,
    Number(f64),
    Text,
    List,
    Object,
}

impl Given {
    pub fn of(value: &Opt) -> Self {
        match value {
            None => Given::Undefined,
            Some(Value::Null) => Given::Null,
            Some(Value::Bool(_)) => Given::Bool,
            Some(Value::Number(n)) => Given::Number(n.as_f64().unwrap_or(f64::NAN)),
            Some(Value::String(_)) => Given::Text,
            Some(Value::Array(_)) => Given::List,
            Some(Value::Object(_)) => Given::Object,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Issue {
    pub code: String,
    pub path: Vec<PathItem>,
    pub message: String,
    pub expected: Option<String>,
    pub received: Option<String>,
    pub origin: Option<String>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub inclusive: Option<bool>,
    pub exact: Option<bool>,
    pub format: Option<String>,
    pub pattern: Option<String>,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub includes: Option<String>,
    pub note: Option<String>,
    pub values: Option<Vec<Value>>,
    pub keys: Option<Vec<String>>,
    pub divisor: Option<f64>,
    pub discriminator: Option<String>,
    pub options: Option<Vec<Value>>,
    pub errors: Option<Vec<Vec<Issue>>>,
    pub params: Option<Value>,
    pub given: Given,
    pub(crate) keep_going: Option<bool>,
}

impl Issue {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        let mut issue = Self::raw(code, Given::Undefined);
        issue.message = message.into();
        issue
    }

    pub fn custom(message: impl Into<String>) -> Self {
        Self::new("custom", message)
    }

    pub(crate) fn raw(code: &str, given: Given) -> Self {
        Issue {
            code: code.into(),
            path: Vec::new(),
            message: String::new(),
            expected: None,
            received: None,
            origin: None,
            minimum: None,
            maximum: None,
            inclusive: None,
            exact: None,
            format: None,
            pattern: None,
            prefix: None,
            suffix: None,
            includes: None,
            note: None,
            values: None,
            keys: None,
            divisor: None,
            discriminator: None,
            options: None,
            errors: None,
            params: None,
            given,
            keep_going: None,
        }
    }

    pub fn at(mut self, item: impl Into<PathItem>) -> Self {
        self.path.push(item.into());
        self
    }

    pub fn path_text(&self) -> String {
        self.path.iter().map(ToString::to_string).collect::<Vec<_>>().join(".")
    }

    pub(crate) fn continuing(mut self, keep_going: bool) -> Self {
        self.keep_going = Some(keep_going);
        self
    }

    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                out.insert(key.into(), value);
            }
        };
        put("code", Some(Value::String(self.code.clone())));
        put("expected", self.expected.clone().map(Value::String));
        put("received", self.received.clone().map(Value::String));
        put("origin", self.origin.clone().map(Value::String));
        put("minimum", self.minimum.map(crate::js::number_value));
        put("maximum", self.maximum.map(crate::js::number_value));
        put("inclusive", self.inclusive.map(Value::Bool));
        put("exact", self.exact.map(Value::Bool));
        put("format", self.format.clone().map(Value::String));
        put("pattern", self.pattern.clone().map(Value::String));
        put("prefix", self.prefix.clone().map(Value::String));
        put("suffix", self.suffix.clone().map(Value::String));
        put("includes", self.includes.clone().map(Value::String));
        put("note", self.note.clone().map(Value::String));
        put("values", self.values.clone().map(Value::Array));
        put("keys", self.keys.clone().map(|k| Value::Array(k.into_iter().map(Value::String).collect())));
        put("divisor", self.divisor.map(crate::js::number_value));
        put("discriminator", self.discriminator.clone().map(Value::String));
        put("options", self.options.clone().map(Value::Array));
        put("errors", self.errors.as_ref().map(|forms| Value::Array(forms.iter().map(|form| Value::Array(form.iter().map(Issue::to_json).collect())).collect())));
        put("params", self.params.clone());
        put(
            "path",
            Some(Value::Array(
                self.path
                    .iter()
                    .map(|p| match p {
                        PathItem::Key(k) => Value::String(k.clone()),
                        PathItem::Index(i) => Value::from(*i),
                    })
                    .collect(),
            )),
        );
        put("message", Some(Value::String(self.message.clone())));
        Value::Object(out)
    }
}

pub type ErrorMap = Arc<dyn Fn(&Issue) -> Option<String> + Send + Sync>;

pub(crate) fn fixed(message: &str) -> ErrorMap {
    let message = message.to_string();
    Arc::new(move |_| Some(message.clone()))
}

pub(crate) fn finalize(mut issue: Issue, own: Option<&ErrorMap>, schema: Option<&ErrorMap>) -> Issue {
    if issue.message.is_empty() {
        issue.message = own
            .and_then(|m| m(&issue))
            .or_else(|| schema.and_then(|m| m(&issue)))
            .or_else(|| plain_words(&issue))
            .unwrap_or_else(|| locale(&issue));
    }
    issue
}

const TYPE_WORDS: &[(&str, &str)] = &[
    ("string", "text"),
    ("number", "a number"),
    ("int", "a whole number"),
    ("bigint", "a whole number"),
    ("boolean", "true or false"),
    ("date", "a date"),
    ("array", "a list"),
    ("tuple", "a list"),
    ("set", "a list"),
    ("object", "an object"),
    ("record", "an object"),
    ("map", "an object"),
    ("file", "a file"),
];

fn given_as(given: Given) -> Option<&'static str> {
    match given {
        Given::Text => Some("text"),
        Given::Number(x) => x.is_finite().then_some("a number"),
        Given::Bool => Some("true or false"),
        Given::List => Some("a list"),
        Given::Object => Some("an object"),
        Given::Undefined | Given::Null => None,
    }
}

fn value_said(value: &Value) -> String {
    match value {
        Value::String(s) if s.is_empty() => "\"\"".into(),
        other => value_string(other),
    }
}

fn one_of(values: &[Value]) -> String {
    if values.len() == 1 {
        return format!("Use {}.", value_said(&values[0]));
    }
    format!("Choose one of: {}.", values.iter().map(value_said).collect::<Vec<_>>().join(", "))
}

fn characters(n: &str) -> String {
    format!("{n} character{}", if n == "1" { "" } else { "s" })
}

fn too_small(issue: &Issue) -> Option<String> {
    let n = number_string(issue.minimum.unwrap_or(f64::NAN));
    let inclusive = issue.inclusive != Some(false);
    let exact = issue.exact == Some(true);
    match issue.origin.as_deref()? {
        "array" | "set" | "map" => Some(if exact {
            format!("Use exactly {n}.")
        } else if (inclusive && n == "1") || (!inclusive && n == "0") {
            "Add at least one.".into()
        } else if inclusive {
            format!("Add at least {n}.")
        } else {
            format!("Add more than {n}.")
        }),
        "string" => Some(if exact {
            format!("Use exactly {}.", characters(&n))
        } else if (inclusive && n == "1") || (!inclusive && n == "0") {
            "This is required.".into()
        } else if inclusive {
            format!("Use at least {}.", characters(&n))
        } else {
            format!("Use more than {}.", characters(&n))
        }),
        "number" | "int" | "bigint" => Some(if inclusive { format!("Use {n} or more.") } else { format!("Use more than {n}.") }),
        "file" => Some(format!("Use a file of at least {n} bytes.")),
        _ => None,
    }
}

fn too_big(issue: &Issue) -> Option<String> {
    let n = number_string(issue.maximum.unwrap_or(f64::NAN));
    let inclusive = issue.inclusive != Some(false);
    let exact = issue.exact == Some(true);
    match issue.origin.as_deref()? {
        "array" | "set" | "map" => Some(if exact {
            format!("Use exactly {n}.")
        } else if inclusive {
            format!("Use at most {n}.")
        } else {
            format!("Use fewer than {n}.")
        }),
        "string" => Some(if exact {
            format!("Use exactly {}.", characters(&n))
        } else if inclusive {
            format!("Use at most {}.", characters(&n))
        } else {
            format!("Use fewer than {}.", characters(&n))
        }),
        "number" | "int" | "bigint" => Some(if inclusive { format!("Use {n} or less.") } else { format!("Use less than {n}.") }),
        "file" => Some(format!("Use a file of at most {n} bytes.")),
        _ => None,
    }
}

const FORMAT_WORDS: &[(&str, &str)] = &[
    ("email", "Use an email address, like name@example.com."),
    ("url", "Use a web address, like https://example.com."),
    ("hostname", "Use a host name, like example.com."),
    ("uuid", "Use a valid id."),
    ("uuidv4", "Use a valid id."),
    ("uuidv6", "Use a valid id."),
    ("uuidv7", "Use a valid id."),
    ("guid", "Use a valid id."),
    ("cuid", "Use a valid id."),
    ("cuid2", "Use a valid id."),
    ("ulid", "Use a valid id."),
    ("xid", "Use a valid id."),
    ("ksuid", "Use a valid id."),
    ("nanoid", "Use a valid id."),
    ("datetime", "Use a date and time, like 2026-11-14T09:30:00Z."),
    ("date", "Use a date, like 2026-11-14."),
    ("time", "Use a time, like 09:30."),
    ("duration", "Use a duration, like P1D for one day."),
    ("e164", "Use a phone number with its country code, like +14155550123."),
    ("ipv4", "Use an IP address, like 192.0.2.1."),
    ("ipv6", "Use an IP address, like 2001:db8::1."),
    ("cidrv4", "Use an IP range, like 192.0.2.0/24."),
    ("cidrv6", "Use an IP range, like 2001:db8::/32."),
    ("mac", "Use a MAC address, like 00:1A:2B:3C:4D:5E."),
    ("emoji", "Use an emoji."),
    ("base64", "Use base64 text."),
    ("base64url", "Use base64url text."),
    ("json_string", "Use valid JSON."),
    ("jwt", "Use a valid token."),
    ("lowercase", "Use lowercase letters only."),
    ("uppercase", "Use capital letters only."),
];

pub const MONTH_WORDS: &str = "A month, like 2026-11.";

pub fn format_of_pattern(given: &str) -> Option<&'static str> {
    let pattern = given.replace(crate::dates::SANE_YEAR_PATTERN, "\\d{4}");
    let has = |re: &str| regex::Regex::new(re).is_ok_and(|r| r.is_match(&pattern));
    if has(r"\{8\}-.*\{4\}-.*\{4\}-.*\{12\}") {
        return Some("uuid");
    }
    if has(r"\\d\{4\}-(?:\\d\{2\}|\(0\[1-9\]\|1\[0-2\]\))(?:\(-\\d\{2\}\)\?)?\$") {
        return Some("month");
    }
    let date = pattern.contains("\\d{4}-") || pattern.contains("[0-9]{4}-");
    let time = pattern.contains("\\d{2}:\\d{2}") || pattern.contains("[0-9]{2}:[0-9]{2}") || pattern.contains(":[0-5]");
    if date && (time || pattern.contains('T')) {
        return Some("date-time");
    }
    if date {
        return Some("date");
    }
    if time {
        return Some("time");
    }
    None
}

fn pattern_words(format: &str) -> &'static str {
    match format {
        "uuid" => "Use a valid id.",
        "month" => "Use a month, like 2026-11.",
        "date-time" => "Use a date and time, like 2026-11-14T09:30:00Z.",
        "date" => "Use a date, like 2026-11-14.",
        _ => "Use a time, like 09:30.",
    }
}

fn bad_format(issue: &Issue) -> String {
    let format = issue.format.as_deref().unwrap_or("");
    if format == "regex"
        && let Some(found) = issue.pattern.as_deref().and_then(format_of_pattern)
    {
        return pattern_words(found).into();
    }
    if format == "starts_with"
        && let Some(prefix) = &issue.prefix
    {
        return format!("Start it with {prefix}.");
    }
    if format == "ends_with"
        && let Some(suffix) = &issue.suffix
    {
        return format!("End it with {suffix}.");
    }
    if format == "includes"
        && let Some(includes) = &issue.includes
    {
        return format!("Include {includes}.");
    }
    FORMAT_WORDS.iter().find(|(k, _)| *k == format).map(|(_, v)| (*v).to_string()).unwrap_or_else(|| "Check how this is written.".into())
}

fn wrong_type(expected: &str, given: Given) -> Option<String> {
    if matches!(given, Given::Undefined | Given::Null) {
        return (expected != "never").then(|| "This is required.".into());
    }
    if expected == "never" {
        return Some("Leave this out.".into());
    }
    if expected == "int" && matches!(given, Given::Number(_)) {
        return Some("Use a whole number.".into());
    }
    if expected == "number" && matches!(given, Given::Number(_)) {
        return Some("Use a number.".into());
    }
    let wanted = TYPE_WORDS.iter().find(|(k, _)| *k == expected)?.1;
    Some(match given_as(given) {
        Some(given) if given != wanted => format!("Use {wanted}, not {given}."),
        _ => format!("Use {wanted}."),
    })
}

pub fn plain_words(issue: &Issue) -> Option<String> {
    match issue.code.as_str() {
        "invalid_type" => wrong_type(issue.expected.as_deref().unwrap_or(""), issue.given),
        "too_small" => too_small(issue),
        "too_big" => too_big(issue),
        "invalid_value" => Some(one_of(issue.values.as_deref().unwrap_or(&[]))),
        "invalid_format" => Some(bad_format(issue)),
        "not_multiple_of" => Some(format!("Use a multiple of {}.", number_string(issue.divisor.unwrap_or(f64::NAN)))),
        "unrecognized_keys" => {
            let keys = issue.keys.as_deref().unwrap_or(&[]);
            Some(if keys.len() == 1 {
                format!("Leave out {}: there is no such field.", keys[0])
            } else {
                format!("Leave out {}: there are no such fields.", keys.join(", "))
            })
        }
        "invalid_key" => Some("One of its keys is not valid.".into()),
        "invalid_element" => Some("One of its items is not valid.".into()),
        "invalid_union" => Some(if issue.inclusive == Some(false) {
            "It fits more than one of the forms it may take; use one.".into()
        } else if let Some(options) = issue.options.as_deref().filter(|o| !o.is_empty()) {
            one_of(options)
        } else {
            "Check this value.".into()
        }),
        "custom" => Some("Check this value.".into()),
        _ => None,
    }
}

fn stringify_primitive(value: &Value) -> String {
    match value {
        Value::String(s) => format!("\"{s}\""),
        other => value_string(other),
    }
}

fn type_name(given: Given) -> String {
    match given {
        Given::Undefined => "undefined".into(),
        Given::Null => "null".into(),
        Given::Bool => "boolean".into(),
        Given::Number(x) if x.is_nan() => "NaN".into(),
        Given::Number(x) if x.is_infinite() => number_string(x),
        Given::Number(_) => "number".into(),
        Given::Text => "string".into(),
        Given::List => "array".into(),
        Given::Object => "object".into(),
    }
}

fn format_noun(format: &str) -> &str {
    match format {
        "regex" => "input",
        "email" => "email address",
        "url" => "URL",
        "emoji" => "emoji",
        "uuid" => "UUID",
        "uuidv4" => "UUIDv4",
        "uuidv6" => "UUIDv6",
        "nanoid" => "nanoid",
        "guid" => "GUID",
        "cuid" => "cuid",
        "cuid2" => "cuid2",
        "ulid" => "ULID",
        "xid" => "XID",
        "ksuid" => "KSUID",
        "datetime" => "ISO datetime",
        "date" => "ISO date",
        "time" => "ISO time",
        "duration" => "ISO duration",
        "ipv4" => "IPv4 address",
        "ipv6" => "IPv6 address",
        "mac" => "MAC address",
        "cidrv4" => "IPv4 range",
        "cidrv6" => "IPv6 range",
        "base64" => "base64-encoded string",
        "base64url" => "base64url-encoded string",
        "json_string" => "JSON string",
        "e164" => "E.164 number",
        "currency_code" => "currency code",
        "credit_card" => "credit card number",
        "iban" => "IBAN",
        "jwt" => "JWT",
        "template_literal" => "input",
        other => other,
    }
}

fn unit(origin: &str) -> Option<&'static str> {
    match origin {
        "string" => Some("characters"),
        "file" => Some("bytes"),
        "array" | "set" => Some("items"),
        "map" => Some("entries"),
        _ => None,
    }
}

pub fn locale(issue: &Issue) -> String {
    match issue.code.as_str() {
        "invalid_type" => {
            let expected = match issue.expected.as_deref().unwrap_or("") {
                "nan" => "NaN",
                other => other,
            };
            format!("Invalid input: expected {expected}, received {}", type_name(issue.given))
        }
        "invalid_value" => {
            let values = issue.values.as_deref().unwrap_or(&[]);
            if values.len() == 1 {
                format!("Invalid input: expected {}", stringify_primitive(&values[0]))
            } else {
                format!("Invalid option: expected one of {}", values.iter().map(stringify_primitive).collect::<Vec<_>>().join("|"))
            }
        }
        "too_big" => {
            let adj = if issue.exact == Some(true) { "exactly " } else if issue.inclusive == Some(true) { "<=" } else { "<" };
            let origin = issue.origin.as_deref().unwrap_or("value");
            let max = number_string(issue.maximum.unwrap_or(f64::NAN));
            match unit(origin) {
                Some(unit) => format!("Too big: expected {origin} to have {adj}{max} {unit}"),
                None => format!("Too big: expected {origin} to be {adj}{max}"),
            }
        }
        "too_small" => {
            let adj = if issue.exact == Some(true) { "exactly " } else if issue.inclusive == Some(true) { ">=" } else { ">" };
            let origin = issue.origin.as_deref().unwrap_or("undefined");
            let min = number_string(issue.minimum.unwrap_or(f64::NAN));
            match unit(origin) {
                Some(unit) => format!("Too small: expected {origin} to have {adj}{min} {unit}"),
                None => format!("Too small: expected {origin} to be {adj}{min}"),
            }
        }
        "invalid_format" => match issue.format.as_deref().unwrap_or("") {
            "starts_with" => format!("Invalid string: must start with \"{}\"", issue.prefix.as_deref().unwrap_or("")),
            "ends_with" => format!("Invalid string: must end with \"{}\"", issue.suffix.as_deref().unwrap_or("")),
            "includes" => format!("Invalid string: must include \"{}\"", issue.includes.as_deref().unwrap_or("")),
            "regex" => format!("Invalid string: must match pattern {}", issue.pattern.as_deref().unwrap_or("undefined")),
            other => format!("Invalid {}", format_noun(other)),
        },
        "not_multiple_of" => format!("Invalid number: must be a multiple of {}", number_string(issue.divisor.unwrap_or(f64::NAN))),
        "unrecognized_keys" => {
            let keys = issue.keys.as_deref().unwrap_or(&[]);
            format!("Unrecognized key{}: {}", if keys.len() > 1 { "s" } else { "" }, keys.iter().map(|k| format!("\"{k}\"")).collect::<Vec<_>>().join(", "))
        }
        "invalid_key" => format!("Invalid key in {}", issue.origin.as_deref().unwrap_or("undefined")),
        "invalid_union" => {
            if let Some(options) = issue.options.as_deref().filter(|o| !o.is_empty()) {
                format!("Invalid discriminator value. Expected {}", options.iter().map(|o| format!("'{}'", value_string(o))).collect::<Vec<_>>().join(" | "))
            } else if issue.inclusive == Some(false) {
                "Invalid input: more than one option matched".into()
            } else {
                "Invalid input".into()
            }
        }
        "invalid_element" => format!("Invalid value in {}", issue.origin.as_deref().unwrap_or("undefined")),
        _ => "Invalid input".into(),
    }
}

pub fn prettify_error(issues: &[Issue]) -> String {
    let mut sorted: Vec<_> = issues.iter().collect();
    sorted.sort_by_key(|issue| issue.path.len());
    let mut lines = Vec::new();
    for issue in sorted {
        lines.push(format!("✖ {}", issue.message));
        if !issue.path.is_empty() {
            let mut path = String::new();
            for (i, part) in issue.path.iter().enumerate() {
                match part {
                    PathItem::Index(n) => path.push_str(&format!("[{n}]")),
                    PathItem::Key(k) if k.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')) => {
                        if i != 0 {
                            path.push('.');
                        }
                        path.push_str(k);
                    }
                    PathItem::Key(k) => path.push_str(&format!("[{}]", Value::String(k.clone()))),
                }
            }
            lines.push(format!("  → at {path}"));
        }
    }
    lines.join("\n")
}

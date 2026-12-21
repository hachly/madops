// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::Value;

use crate::js;
use crate::phone_metadata::{METADATA, MOBILE_EXAMPLES};

static META: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(METADATA).expect("phone metadata"));
static PATTERNS: LazyLock<Mutex<HashMap<String, Regex>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn regex(source: String) -> Regex {
    let mut cache = PATTERNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(r) = cache.get(&source) {
        return r.clone();
    }
    let r = Regex::new(&source.replace(r"\d", "[0-9]")).unwrap_or_else(|_| Regex::new("[^\\s\\S]").expect("never"));
    cache.insert(source, r.clone());
    r
}

fn entirely(text: &str, pattern: &str) -> bool {
    regex(format!("^(?:{pattern})$")).is_match(text)
}

fn at_start(text: &str, pattern: &str) -> bool {
    regex(format!("^(?:{pattern})")).is_match(text)
}

fn truthy_str(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn js_replacement(template: &str) -> String {
    let mut out = String::with_capacity(template.len() + 8);
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$' {
            if let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
                chars.next();
                out.push_str(&format!("${{{d}}}"));
                continue;
            }
            out.push_str("$$");
            continue;
        }
        out.push(c);
    }
    out
}

pub(crate) fn has_country(country: &str) -> bool {
    META["countries"].as_object().is_some_and(|c| c.contains_key(country))
}

fn codes_for_calling(code: &str) -> Option<Vec<&'static str>> {
    let list = META["country_calling_codes"].get(code)?.as_array()?;
    let codes: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
    if codes.len() == 1 && codes[0].len() == 3 {
        return None;
    }
    Some(codes)
}

fn non_geographic(code: &str) -> Option<&'static Value> {
    META["nonGeographic"].get(code)
}

fn has_calling_code(code: &str) -> bool {
    codes_for_calling(code).is_some() || non_geographic(code).is_some()
}

#[derive(Clone, Copy)]
struct Plan {
    m: &'static Value,
}

impl Plan {
    fn country(country: &str) -> Option<Self> {
        META["countries"].get(country).map(|m| Self { m })
    }

    fn calling(code: &str) -> Option<Self> {
        if let Some(codes) = codes_for_calling(code) {
            return codes.first().and_then(|c| Self::country(c));
        }
        non_geographic(code).map(|m| Self { m })
    }

    fn default_for_code(self) -> Option<Self> {
        Self::calling(self.calling_code())
    }

    fn calling_code(self) -> &'static str {
        self.m[0].as_str().unwrap_or("")
    }

    fn idd_prefix(self) -> Option<&'static str> {
        truthy_str(self.m.get(1))
    }

    fn national_number_pattern(self) -> &'static str {
        self.m[2].as_str().unwrap_or("")
    }

    fn possible_lengths(self) -> Option<Vec<usize>> {
        self.m.get(3)?.as_array().map(|a| a.iter().filter_map(Value::as_u64).map(|n| usize::try_from(n).unwrap_or(usize::MAX)).collect())
    }

    fn formats(self) -> Vec<&'static Value> {
        let own = self.m.get(4).and_then(Value::as_array);
        let list = own.or_else(|| self.default_for_code().and_then(|d| d.m.get(4)).and_then(Value::as_array));
        list.map(|l| l.iter().collect()).unwrap_or_default()
    }

    fn national_prefix(self) -> Option<&'static str> {
        truthy_str(self.m.get(5))
    }

    fn national_prefix_formatting_rule(self) -> Option<&'static str> {
        truthy_str(self.m.get(6)).or_else(|| self.default_for_code().and_then(|d| truthy_str(d.m.get(6))))
    }

    fn national_prefix_for_parsing(self) -> Option<&'static str> {
        truthy_str(self.m.get(7)).or_else(|| self.national_prefix())
    }

    fn national_prefix_transform_rule(self) -> Option<&'static str> {
        truthy_str(self.m.get(8))
    }

    fn leading_digits(self) -> Option<&'static str> {
        truthy_str(self.m.get(10))
    }

    fn types(self) -> Option<&'static Vec<Value>> {
        self.m.get(11).and_then(Value::as_array)
    }

    fn has_types(self) -> bool {
        self.types().is_some_and(|t| !t.is_empty())
    }

    fn kind(self, index: usize) -> Option<Kind> {
        if !self.has_types() {
            return None;
        }
        let t = self.types()?.get(index)?.as_array()?;
        let pattern = t.first().and_then(Value::as_str).unwrap_or("");
        let lengths = t.get(1).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|n| usize::try_from(n).unwrap_or(usize::MAX)).collect()).or_else(|| self.possible_lengths());
        Some(Kind { pattern, lengths })
    }
}

struct Kind {
    pattern: &'static str,
    lengths: Option<Vec<usize>>,
}

const FIXED_LINE: usize = 0;
const NON_FIXED_LINE: [usize; 9] = [1, 3, 2, 9, 8, 4, 7, 6, 5];

fn type_equal(national: &str, index: usize, plan: Plan) -> bool {
    let Some(kind) = plan.kind(index) else { return false };
    if kind.pattern.is_empty() {
        return false;
    }
    if let Some(lengths) = &kind.lengths
        && !lengths.contains(&national.len())
    {
        return false;
    }
    entirely(national, kind.pattern)
}

fn number_type(national: &str, plan: Plan) -> bool {
    if !entirely(national, plan.national_number_pattern()) {
        return false;
    }
    if type_equal(national, FIXED_LINE, plan) {
        return true;
    }
    NON_FIXED_LINE.iter().any(|t| type_equal(national, *t, plan))
}

#[derive(PartialEq, Eq)]
enum Length {
    Possible,
    TooShort,
    TooLong,
    Invalid,
}

fn check_length(national: &str, plan: Plan) -> Length {
    let Some(lengths) = plan.possible_lengths() else { return Length::Possible };
    let Some(&minimum) = lengths.first() else { return Length::Invalid };
    let actual = national.len();
    if minimum == actual {
        Length::Possible
    } else if minimum > actual {
        Length::TooShort
    } else if lengths.last().is_some_and(|l| *l < actual) {
        Length::TooLong
    } else if lengths.iter().skip(1).any(|l| *l == actual) {
        Length::Possible
    } else {
        Length::Invalid
    }
}

fn country_by_calling_code(code: &str, national: &str) -> Option<&'static str> {
    let countries = codes_for_calling(code)?;
    if countries.len() == 1 {
        return countries.first().copied();
    }
    for country in countries {
        let plan = Plan::country(country)?;
        if let Some(leading) = plan.leading_digits() {
            if !national.is_empty() && at_start(national, leading) {
                return Some(country);
            }
        } else if number_type(national, plan) {
            return Some(country);
        }
    }
    None
}

fn from_possibly_incomplete(number: &str, plan: Plan) -> String {
    if number.is_empty() {
        return number.to_owned();
    }
    let Some(prefix) = plan.national_prefix_for_parsing() else { return number.to_owned() };
    let re = regex(format!("^(?:{prefix})"));
    let Some(caps) = re.captures(number) else { return number.to_owned() };
    let count = caps.len() - 1;
    let has_groups = count > 0 && caps.get(count).is_some_and(|m| !m.as_str().is_empty());
    match plan.national_prefix_transform_rule() {
        Some(rule) if has_groups => re.replace(number, js_replacement(rule).as_str()).into_owned(),
        _ => number[caps.get(0).map_or(0, |m| m.end())..].to_owned(),
    }
}

fn extract_national(number: &str, plan: Plan) -> String {
    let national = from_possibly_incomplete(number, plan);
    if national != number {
        let nnp = plan.national_number_pattern();
        if entirely(number, nnp) && !entirely(&national, nnp) {
            return number.to_owned();
        }
        if plan.possible_lengths().is_some() {
            let country = country_by_calling_code(plan.calling_code(), &national);
            let checked = country.and_then(Plan::country).unwrap_or(plan);
            if matches!(check_length(&national, checked), Length::TooShort | Length::Invalid) {
                return number.to_owned();
            }
        }
    }
    national
}

fn digit_of(c: char) -> Option<char> {
    match c {
        '0'..='9' => Some(c),
        '\u{FF10}'..='\u{FF19}' => char::from_digit(u32::from(c) - 0xFF10, 10),
        '\u{0660}'..='\u{0669}' => char::from_digit(u32::from(c) - 0x0660, 10),
        '\u{06F0}'..='\u{06F9}' => char::from_digit(u32::from(c) - 0x06F0, 10),
        _ => None,
    }
}

fn parse_incomplete(text: &str) -> String {
    let mut out = String::new();
    for c in text.encode_utf16() {
        let c = char::from_u32(u32::from(c)).unwrap_or('\u{FFFD}');
        if c == '+' {
            if out.is_empty() {
                out.push('+');
            }
            continue;
        }
        if let Some(d) = digit_of(c) {
            out.push(d);
        }
    }
    out
}

fn strip_idd(number: &str, country: &str) -> Option<String> {
    let plan = Plan::country(country)?;
    let idd = plan.idd_prefix()?;
    let m = regex(format!("^(?:{idd})")).find(number)?;
    let rest = &number[m.end()..];
    if rest.chars().find(|c| digit_of(*c).is_some()) == Some('0') {
        return None;
    }
    Some(rest.to_owned())
}

fn without_plus_sign(number: &str, country: &str) -> Option<(String, String)> {
    let plan = Plan::country(country)?;
    let code = plan.calling_code();
    let shorter = number.strip_prefix(code)?;
    let shorter_national = extract_national(shorter, plan);
    let national = extract_national(number, plan);
    let nnp = plan.national_number_pattern();
    if (!entirely(&national, nnp) && entirely(&shorter_national, nnp)) || check_length(&national, plan) == Length::TooLong {
        return Some((code.to_owned(), shorter.to_owned()));
    }
    None
}

enum CallingCode {
    Found(String, String),
    Bare(String),
    Nothing,
}

fn extract_calling_code(number: &str, default_country: Option<&str>) -> CallingCode {
    if number.is_empty() {
        return CallingCode::Nothing;
    }
    let mut number = number.to_owned();
    if !number.starts_with('+') {
        match default_country.and_then(|c| strip_idd(&number, c)) {
            Some(stripped) if !stripped.is_empty() && stripped != number => number = format!("+{stripped}"),
            _ => {
                if let Some(c) = default_country
                    && let Some((code, shorter)) = without_plus_sign(&number, c)
                {
                    return CallingCode::Found(code, shorter);
                }
                return CallingCode::Bare(number);
            }
        }
    }
    if number.as_bytes().get(1) == Some(&b'0') {
        return CallingCode::Nothing;
    }
    let mut i = 2;
    while i - 1 <= 3 && i <= number.len() {
        let code = &number[1..i];
        if has_calling_code(code) {
            return CallingCode::Found(code.to_owned(), number[i..].to_owned());
        }
        i += 1;
    }
    CallingCode::Nothing
}

const DIGITS: &str = r"0-9\x{FF10}-\x{FF19}\x{0660}-\x{0669}\x{06F0}-\x{06F9}";
const PUNCTUATION: &str = r"\-\x{2010}-\x{2015}\x{2212}\x{30FC}\x{FF0D}\x{FF0F}/\x{FF0E}. \x{A0}\x{AD}\x{200B}\x{2060}\x{3000}()\x{FF08}\x{FF09}\x{FF3B}\x{FF3D}\[\]~\x{2053}\x{223C}\x{FF5E}";

static START: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"[+\x{{FF0B}}{DIGITS}]")).expect("start"));
static AFTER_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"[^{DIGITS}#]+$")).expect("after end"));
static VIABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i)^[{DIGITS}]{{2}}$|^[+\x{{FF0B}}]{{0,1}}(?:[{PUNCTUATION}]*[{DIGITS}]){{3,}}[{PUNCTUATION}{DIGITS}]*$")).expect("viable")
});
static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("[{PUNCTUATION}]+")).expect("separators"));

fn formatted_number(text: &str) -> Option<String> {
    if text.is_empty() || js::len16(text) > 250 || text.contains(";phone-context=") {
        return None;
    }
    let start = START.find(text)?.start();
    let rest = &text[start..];
    let number = AFTER_END.replace(rest, "").into_owned();
    (js::len16(&number) >= 2 && VIABLE.is_match(&number)).then_some(number)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Parsed {
    pub country: Option<String>,
    pub calling_code: String,
    pub national: String,
}

pub(crate) fn parse(text: &str, default_country: Option<&str>) -> Option<Parsed> {
    let default_country = default_country.filter(|c| has_country(c));
    let formatted = formatted_number(text)?;
    let digits = parse_incomplete(&formatted);
    let (mut country, calling_code, number, mut plan) = match extract_calling_code(&digits, default_country) {
        CallingCode::Found(code, number) => {
            let plan = Plan::calling(&code)?;
            (None, code, number, plan)
        }
        CallingCode::Bare(number) if !number.is_empty() => {
            let c = default_country?;
            let plan = Plan::country(c)?;
            (Some(c.to_owned()), plan.calling_code().to_owned(), number, plan)
        }
        _ => return None,
    };
    if number.is_empty() {
        return None;
    }
    let national = extract_national(&parse_incomplete(&number), plan);
    if let Some(exact) = country_by_calling_code(&calling_code, &national) {
        country = Some(exact.to_owned());
        plan = Plan::country(exact)?;
    }
    let _ = plan;
    if national.len() < 2 || national.len() > 17 {
        return None;
    }
    Some(Parsed { country, calling_code, national })
}

impl Parsed {
    fn plan(&self) -> Option<Plan> {
        match &self.country {
            Some(c) if c != "001" => Plan::country(c),
            _ => Plan::calling(&self.calling_code),
        }
    }

    pub(crate) fn number(&self) -> String {
        format!("+{}{}", self.calling_code, self.national)
    }

    pub(crate) fn is_possible(&self) -> bool {
        let Some(plan) = self.plan() else { return false };
        if plan.possible_lengths().is_some() {
            return check_length(&self.national, plan) == Length::Possible;
        }
        non_geographic(&self.calling_code).is_some()
    }

    pub(crate) fn is_valid(&self) -> bool {
        let Some(plan) = self.plan() else { return false };
        if plan.has_types() { number_type(&self.national, plan) } else { entirely(&self.national, plan.national_number_pattern()) }
    }

    pub(crate) fn possible_countries(&self) -> Vec<String> {
        if let Some(c) = &self.country {
            return vec![c.clone()];
        }
        let Some(countries) = codes_for_calling(&self.calling_code) else { return Vec::new() };
        countries
            .into_iter()
            .filter(|c| Plan::country(c).and_then(Plan::possible_lengths).is_some_and(|l| l.contains(&self.national.len())))
            .map(str::to_owned)
            .collect()
    }

    fn formatted(&self, international: bool) -> Option<String> {
        let plan = self.plan()?;
        let national = &self.national;
        let format = plan.formats().into_iter().find(|f| {
            let leading = f.get(2).and_then(Value::as_array);
            if let Some(last) = leading.and_then(|l| l.last()).and_then(Value::as_str)
                && !at_start(national, last)
            {
                return false;
            }
            entirely(national, f[0].as_str().unwrap_or(""))
        });
        let Some(f) = format else { return Some(national.clone()) };
        let pattern = f[0].as_str().unwrap_or("");
        let base = f[1].as_str().unwrap_or("");
        let template = if international {
            truthy_str(f.get(5)).unwrap_or(base).to_owned()
        } else {
            match truthy_str(f.get(3)).or_else(|| plan.national_prefix_formatting_rule()) {
                Some(rule) => with_first_group(base, rule),
                None => base.to_owned(),
            }
        };
        let out = regex(pattern.to_owned()).replace(national, js_replacement(&template).as_str()).into_owned();
        Some(if international { js::trim(&SEPARATORS.replace_all(&out, " ")).to_owned() } else { out })
    }

    pub(crate) fn format_national(&self) -> String {
        if self.national.is_empty() {
            return String::new();
        }
        self.formatted(false).unwrap_or_else(|| self.national.clone())
    }

    pub(crate) fn format_international(&self) -> String {
        match self.formatted(true) {
            Some(n) => format!("+{} {n}", self.calling_code),
            None => format!("+{} {}", self.calling_code, self.national),
        }
    }
}

fn with_first_group(format: &str, rule: &str) -> String {
    let bytes = format.as_bytes();
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i] == b'$' && bytes[i + 1].is_ascii_digit() {
            let group = &format[i..i + 2];
            return format!("{}{}{}", &format[..i], rule.replace("$1", group), &format[i + 2..]);
        }
    }
    format.to_owned()
}

pub(crate) fn example(country: &str) -> Option<Parsed> {
    let at = MOBILE_EXAMPLES.binary_search_by(|(c, _)| (*c).cmp(country)).ok()?;
    let plan = Plan::country(country)?;
    Some(Parsed { country: Some(country.to_owned()), calling_code: plan.calling_code().to_owned(), national: MOBILE_EXAMPLES[at].1.to_owned() })
}

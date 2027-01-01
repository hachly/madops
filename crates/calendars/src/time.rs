// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use madops_base::shared::{js, wall_clock, words};
use madops_base::shared::{RecurrenceBeside, RecurrenceProblem, RecurrenceRule, parse_recurrence, recurrence_dates};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::zone_names::{TABLES, ZONE_NAMES};

pub const MINUTE: i64 = 60_000;
pub const DAY: i64 = 86_400_000;

pub const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

pub fn day_name(day: &str) -> &'static str {
    match day {
        "mon" => "Monday",
        "tue" => "Tuesday",
        "wed" => "Wednesday",
        "thu" => "Thursday",
        "fri" => "Friday",
        "sat" => "Saturday",
        _ => "Sunday",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub opens: String,
    pub closes: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeekDay {
    pub day: String,
    pub windows: Vec<Window>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateHours {
    pub date: String,
    pub windows: Vec<Window>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hours {
    pub time_zone: String,
    pub weekly: Vec<WeekDay>,
    #[serde(default)]
    pub exceptions: Vec<DateHours>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<DateHours>,
}

impl Hours {
    pub fn from_value(value: &Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: i64,
    pub end: i64,
}

pub fn offset_at(time_zone: &str, at: i64) -> i64 {
    let ms = wall_clock::offset_at(at, time_zone);
    ms / MINUTE
}

pub fn offset_text(minutes: i64) -> String {
    let sign = if minutes < 0 { '-' } else { '+' };
    let abs = minutes.abs();
    format!("{sign}{:02}:{:02}", abs / 60, abs % 60)
}

fn parse_offset(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 6 || (b[0] != b'+' && b[0] != b'-') || b[3] != b':' || ![1, 2, 4, 5].iter().all(|i| b[*i].is_ascii_digit()) {
        return None;
    }
    let hours: i64 = text[1..3].parse().ok()?;
    let minutes: i64 = text[4..6].parse().ok()?;
    Some(if b[0] == b'-' { -1 } else { 1 } * (hours * 60 + minutes))
}

fn date_parts(date: &str) -> (i64, i64, i64) {
    let mut it = date.split('-').map(|p| p.parse::<i64>().unwrap_or(0));
    let y = it.next().unwrap_or(0);
    let m = it.next().unwrap_or(1);
    let d = it.next().unwrap_or(1);
    (y, m, d)
}

fn date_utc(y: i64, month0: i64, d: i64, hh: i64, mm: i64) -> i64 {
    js::date_utc(y, month0, d, hh, mm, 0)
}

fn wall_of(date: &str, time: &str) -> i64 {
    let (y, mo, d) = date_parts(date);
    let (hh, mm) = if time == "24:00" {
        (24, 0)
    } else {
        let mut it = time.split(':').map(|p| p.parse::<i64>().unwrap_or(0));
        (it.next().unwrap_or(0), it.next().unwrap_or(0))
    };
    date_utc(y, mo - 1, d, hh, mm)
}

pub fn day_of_ms(ms: i64) -> String {
    js::iso_date(ms)
}

pub fn date_ms(date: &str) -> i64 {
    js::parse_iso_midnight(date).unwrap_or(0)
}

#[derive(Clone, Debug)]
pub struct Resolved {
    pub at: i64,
    pub exists: bool,
    pub choices: Vec<i64>,
}

pub fn resolve_local(date: &str, time: &str, time_zone: &str, offset: Option<&str>) -> Resolved {
    let wall = wall_of(date, time);
    let before = offset_at(time_zone, wall - 36 * 3_600_000);
    let after = offset_at(time_zone, wall + 36 * 3_600_000);
    let mut offs: Vec<i64> = Vec::new();
    for off in [before, after, offset_at(time_zone, wall)] {
        if !offs.contains(&off) {
            offs.push(off);
        }
    }
    let mut choices: Vec<i64> = Vec::new();
    for off in offs {
        let t = wall - off * MINUTE;
        if offset_at(time_zone, t) == off && !choices.contains(&t) {
            choices.push(t);
        }
    }
    choices.sort_unstable();
    if choices.is_empty() {
        return Resolved { at: wall - before * MINUTE, exists: false, choices };
    }
    if let Some(offset) = offset {
        if let Some(wanted) = parse_offset(offset) {
            if let Some(picked) = choices.iter().find(|t| offset_at(time_zone, **t) == wanted) {
                return Resolved { at: *picked, exists: true, choices };
            }
        }
    }
    Resolved { at: choices[0], exists: true, choices }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalParts {
    pub date: String,
    pub time: String,
    pub weekday: &'static str,
    pub offset: String,
}

fn wall_minute(at: i64, time_zone: &str) -> i64 {
    let second = at.div_euclid(1000) * 1000;
    let wall = second + wall_clock::offset_at(second, time_zone);
    wall.div_euclid(MINUTE) * MINUTE
}

pub fn local_of(at: i64, time_zone: &str) -> LocalParts {
    let p = js::parts(wall_minute(at, time_zone));
    let date = format!("{}-{:02}-{:02}", p.year, p.month, p.day);
    let time = format!("{:02}:{:02}", p.hour, p.minute);
    let weekday = weekday_of(&date);
    LocalParts { date, time, weekday, offset: offset_text(offset_at(time_zone, at)) }
}

pub fn weekday_of(date: &str) -> &'static str {
    WEEKDAYS[js::parts(date_ms(date)).weekday as usize]
}

pub fn add_days(date: &str, days: i64) -> String {
    day_of_ms(date_ms(date) + days * DAY)
}

pub fn days_between(from: &str, to: &str) -> i64 {
    ((date_ms(to) - date_ms(from)) as f64 / DAY as f64).round() as i64
}

pub fn zone_name(at: i64, time_zone: &str) -> String {
    let off = offset_at(time_zone, at);
    let key = time_zone.to_ascii_lowercase();
    let named = ZONE_NAMES.binary_search_by(|(k, _)| (*k).cmp(key.as_str())).ok().and_then(|i| {
        let eras = TABLES[ZONE_NAMES[i].1].iter().find(|(o, _)| *o == off)?.1;
        eras.iter().rev().find(|(from, _)| *from <= at).or_else(|| eras.first()).and_then(|(_, name)| *name)
    });
    match named {
        Some(name) => name.to_owned(),
        None if off == 0 => "GMT".to_owned(),
        None => format!("GMT{}", offset_text(off)),
    }
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub fn day_words(at: i64, time_zone: &str, with_year: bool) -> String {
    let p = js::parts(wall_minute(at, time_zone));
    let weekday = day_name(WEEKDAYS[p.weekday as usize]);
    let month = MONTHS[(p.month - 1) as usize];
    if with_year { format!("{weekday} {} {month} {}", p.day, p.year) } else { format!("{weekday} {} {month}", p.day) }
}

pub use wall_clock::Clock;

fn clock_words(at: i64, time_zone: &str, with_year: bool, clock: Clock) -> String {
    let p = js::parts(wall_minute(at, time_zone));
    let (h, m) = (p.hour, p.minute);
    let time = match clock {
        Clock::H24 => format!("{h:02}:{m:02}"),
        Clock::H12 => {
            let hour = if h % 12 == 0 { 12 } else { h % 12 };
            format!("{hour}:{m:02} {}", if h < 12 { "AM" } else { "PM" })
        }
    };
    format!("{}, {time}", day_words(at, time_zone, with_year))
}

pub fn spoken_clock(at: i64, time_zone: &str, with_year: bool, clock: Clock) -> String {
    format!("{} {}", clock_words(at, time_zone, with_year, clock), zone_name(at, time_zone))
}

pub fn spoken(at: i64, time_zone: &str, with_year: bool) -> String {
    spoken_clock(at, time_zone, with_year, Clock::H12)
}

fn at_home(at: i64, time_zone: &str, home: Option<&str>) -> bool {
    home.is_some_and(|home| wall_minute(at, home) == wall_minute(at, time_zone))
}

pub fn spoken_for(at: i64, time_zone: &str, with_year: bool, locale: Option<&str>, home: Option<&str>) -> String {
    let wall = js::parts(wall_minute(at, time_zone));
    let when = locale.and_then(|locale| locale_when(locale, &wall, with_year)).unwrap_or_else(|| clock_words(at, time_zone, with_year, Clock::H12));
    match zone_said(at, time_zone, home) {
        Some(name) => format!("{when} {name}"),
        None => when,
    }
}

pub fn zone_said(at: i64, time_zone: &str, home: Option<&str>) -> Option<String> {
    (!at_home(at, time_zone, home)).then(|| zone_name(at, time_zone))
}

fn region_of(locale: &str) -> Option<&str> {
    locale.split('-').skip(1).find(|part| (part.len() == 2 && part.bytes().all(|b| b.is_ascii_uppercase())) || (part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit())))
}

fn locale_when(locale: &str, wall: &js::Parts, with_year: bool) -> Option<String> {
    use crate::spoken_data::{FALLBACK, LANGUAGES, LOCALES, MONTHS, PERIODS, STYLES, WEEKDAYS};
    let language = locale.split('-').next().filter(|l| !l.is_empty())?;
    let found = |table: &[(&str, usize)], key: &str| table.binary_search_by(|(k, _)| (*k).cmp(key)).ok().map(|i| table[i].1);
    let style = &STYLES[found(LOCALES, locale).or_else(|| found(LANGUAGES, language)).unwrap_or(FALLBACK)];
    let h23 = region_of(locale).map_or(language != "en", |region| wall_clock::clock_of(Some(region)) == Some(Clock::H24));
    let v = usize::from(with_year) * 2 + usize::from(h23);
    let digits: Vec<char> = style.digits.chars().collect();
    let number = |n: i64, two: bool| -> String {
        let text = if two { format!("{n:02}") } else { n.to_string() };
        text.chars().map(|c| c.to_digit(10).and_then(|d| digits.get(d as usize).copied()).unwrap_or(c)).collect()
    };
    let hour = if h23 { wall.hour } else if wall.hour % 12 == 0 { 12 } else { wall.hour % 12 };
    let template = if language == "es" { style.templates[v].replacen("\u{1},", "\u{1}", 1) } else { style.templates[v].to_owned() };
    let mut out = String::new();
    for c in template.chars() {
        match c {
            '\u{1}' => out.push_str(WEEKDAYS[style.weekdays[v]][wall.weekday as usize]),
            '\u{2}' if language == "fr" => out.push_str(&words::day_said(language, wall.day)),
            '\u{2}' => out.push_str(&number(wall.day, style.day2[v])),
            '\u{3}' => out.push_str(MONTHS[style.months[v]][(wall.month - 1) as usize]),
            '\u{4}' => out.push_str(&number(wall.year, false)),
            '\u{5}' => out.push_str(&number(hour, style.hour2[v])),
            '\u{6}' => out.push_str(&number(wall.minute, true)),
            '\u{7}' => out.push_str(PERIODS[style.periods[v]][wall.hour as usize]),
            other => out.push(other),
        }
    }
    Some(out)
}

pub fn locale_in(language: &str, locale: Option<&str>) -> Option<String> {
    let Some(locale) = locale else { return (language != "en").then(|| language.to_owned()) };
    if locale.split('-').next() == Some(language) { Some(locale.to_owned()) } else { wall_clock::business_locale(Some(language), region_of(locale)) }
}

pub struct DateTile {
    pub weekday: String,
    pub long_weekday: String,
    pub day: String,
    pub month: String,
    pub hours: String,
}

pub fn date_tile(start: i64, end: i64, time_zone: &str, locale: Option<&str>, home: Option<&str>) -> DateTile {
    use crate::spoken_data::{FALLBACK, LANGUAGES, LOCALES, MONTHS as NAMES, STYLES, WEEKDAYS as DAYS};
    let wall = js::parts(wall_minute(start, time_zone));
    let language = locale.and_then(|l| l.split('-').next()).filter(|l| !l.is_empty()).unwrap_or("en");
    let found = |table: &[(&str, usize)], key: &str| table.binary_search_by(|(k, _)| (*k).cmp(key)).ok().map(|i| table[i].1);
    let style = &STYLES[locale.and_then(|l| found(LOCALES, l)).or_else(|| found(LANGUAGES, language)).unwrap_or(FALLBACK)];
    let digits: Vec<char> = style.digits.chars().collect();
    let number = |n: i64| -> String { n.to_string().chars().map(|c| c.to_digit(10).and_then(|d| digits.get(d as usize).copied()).unwrap_or(c)).collect() };
    let long_weekday = DAYS[style.weekdays[0]][wall.weekday as usize].to_owned();
    let month = NAMES[style.months[0]][(wall.month - 1) as usize].to_owned();
    let english = language == "en";
    let clock = match locale.and_then(region_of) {
        Some(region) => wall_clock::clock_of(Some(region)).unwrap_or(Clock::H12),
        None => Clock::H12,
    };
    let time = |at: i64| {
        let p = js::parts(wall_minute(at, time_zone));
        match clock {
            Clock::H24 => format!("{:02}:{:02}", p.hour, p.minute),
            Clock::H12 => format!("{}:{:02} {}", if p.hour % 12 == 0 { 12 } else { p.hour % 12 }, p.minute, if p.hour < 12 { "AM" } else { "PM" }),
        }
    };
    DateTile {
        weekday: if english { long_weekday.chars().take(3).collect() } else { long_weekday.clone() },
        long_weekday,
        day: number(wall.day),
        month: if english { month.chars().take(3).collect() } else { month },
        hours: if at_home(start, time_zone, home) { format!("{} \u{2013} {}", time(start), time(end)) } else { format!("{} \u{2013} {} {}", time(start), time(end), zone_name(start, time_zone)) },
    }
}

pub fn windows_on(hours: &Hours, date: &str) -> Vec<Window> {
    let day = weekday_of(date);
    let own: Vec<Window> = match hours.exceptions.iter().find(|e| e.date == date) {
        Some(exception) => exception.windows.clone(),
        None => hours.weekly.iter().filter(|w| w.day == day).flat_map(|w| w.windows.clone()).collect(),
    };
    let Some(business) = hours.closed.iter().find(|e| e.date == date) else { return own };
    let both = |a: &Window, b: &Window| {
        let opens = a.opens.as_str().max(b.opens.as_str());
        let (next_day, closes) = closing(a).min(closing(b));
        (next_day || opens < closes).then(|| Window { opens: opens.to_owned(), closes: closes.to_owned() })
    };
    own.iter().flat_map(|a| business.windows.iter().filter_map(|b| both(a, b))).collect()
}

fn closing(w: &Window) -> (bool, &str) {
    let closes = if w.closes == "24:00" { "00:00" } else { w.closes.as_str() };
    (closes <= w.opens.as_str(), closes)
}

pub fn open_spans(hours: &Hours, from: i64, to: i64) -> Vec<Span> {
    let first = add_days(&local_of(from, &hours.time_zone).date, -1);
    let last = add_days(&local_of(to, &hours.time_zone).date, 1);
    let mut out: Vec<Span> = Vec::new();
    let mut date = first;
    while date <= last {
        for w in windows_on(hours, &date) {
            let start = resolve_local(&date, &w.opens, &hours.time_zone, None).at;
            let (next_day, closes) = closing(&w);
            let until = if next_day { add_days(&date, 1) } else { date.clone() };
            let end = resolve_local(&until, closes, &hours.time_zone, None).at;
            if end > start && end > from && start < to {
                out.push(Span { start, end });
            }
        }
        date = add_days(&date, 1);
    }
    out.sort_by_key(|s| s.start);
    out
}

pub fn merge(spans: &[Span]) -> Vec<Span> {
    let mut sorted = spans.to_vec();
    sorted.sort_by_key(|s| s.start);
    let mut out: Vec<Span> = Vec::new();
    for span in sorted {
        match out.last_mut() {
            Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
            _ => out.push(span),
        }
    }
    out
}

pub fn intersect(a: &[Span], b: &[Span]) -> Vec<Span> {
    let mut out = Vec::new();
    for x in a {
        for y in b {
            let start = x.start.max(y.start);
            let end = x.end.min(y.end);
            if end > start {
                out.push(Span { start, end });
            }
        }
    }
    merge(&out)
}

pub fn covers(spans: &[Span], start: i64, end: i64) -> bool {
    spans.iter().any(|s| s.start <= start && s.end >= end)
}

pub fn overlaps(a: Span, b: Span) -> bool {
    a.start < b.end && b.start < a.end
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    pub rule: String,
    pub time_zone: String,
    pub starts_on: String,
    pub starts_at: Option<String>,
    pub count: Option<f64>,
    pub until: Option<String>,
}

fn parsed(rule: &Rule) -> Result<RecurrenceRule, RecurrenceProblem> {
    parse_recurrence(&rule.rule, &RecurrenceBeside { count: rule.count, until: rule.until.clone(), skips_short_months: true })
}

fn expanded(rule: &Rule) -> Result<Vec<String>, RecurrenceProblem> {
    recurrence_dates(&parsed(rule)?, &rule.starts_on, madops_base::shared::recurrence::RECURRENCE_LIMIT)
}

pub fn rule_problem(rule: &Rule) -> Option<String> {
    expanded(rule).err().map(|problem| format!("{}: {}", problem.part, problem.message))
}

static SERIES_DATES: LazyLock<Mutex<HashMap<String, std::sync::Arc<Vec<String>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn rule_dates(rule: &Rule) -> Result<std::sync::Arc<Vec<String>>, madops_base::error::Error> {
    let key = format!("{}\u{1}{}\u{1}{:?}\u{1}{:?}", rule.rule, rule.starts_on, rule.count, rule.until);
    if let Some(found) = SERIES_DATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) {
        return Ok(found.clone());
    }
    let dates = std::sync::Arc::new(expanded(rule).map_err(|p| madops_base::error::Error::other(format!("a series kept a rule that is not valid: {}", p.message)))?);
    let mut cache = SERIES_DATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if cache.len() >= 256 {
        cache.clear();
    }
    cache.insert(key, dates.clone());
    Ok(dates)
}

pub fn rule_endless(rule: &Rule) -> bool {
    match parsed(rule) {
        Ok(parsed) => parsed.count.is_none() && parsed.until.is_none(),
        Err(_) => false,
    }
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::js;
use crate::wall_clock::{add_days, instant_at, is_local_date, weekday_of};

mod ical;
pub use ical::rrule_between;

pub const RECURRENCE_LIMIT: usize = 200;
pub const RECURRENCE_YEARS: i64 = 100;
pub const MAX_INTERVAL: i64 = 999;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Frequency {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RuleDay {
    Mo,
    Tu,
    We,
    Th,
    Fr,
    Sa,
    Su,
}

const DAYS: [(&str, RuleDay); 7] = [("MO", RuleDay::Mo), ("TU", RuleDay::Tu), ("WE", RuleDay::We), ("TH", RuleDay::Th), ("FR", RuleDay::Fr), ("SA", RuleDay::Sa), ("SU", RuleDay::Su)];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurrenceRule {
    pub freq: Frequency,
    pub interval: i64,
    pub count: Option<i64>,
    pub until: Option<String>,
    pub by_day: Vec<RuleDay>,
    pub by_month_day: Vec<i64>,
    pub by_month: Vec<i64>,
    pub skips_short_months: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecurrenceProblem {
    pub part: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurrenceStart {
    pub date: String,
    pub time: String,
    pub time_zone: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrence {
    pub date: String,
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RecurrenceBeside {
    pub count: Option<f64>,
    pub until: Option<String>,
    pub skips_short_months: bool,
}

pub const LAST_DAY_WORDS: &str = "An iCalendar rule. BYMONTHDAY=-1 is the last day of the month, and a month without the day named uses its last day.";

const PARTS: [&str; 7] = ["FREQ", "INTERVAL", "COUNT", "UNTIL", "BYDAY", "BYMONTHDAY", "BYMONTH"];
const LAST_DAY: i64 = -1;
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTH_DAYS: [i64; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn problem<T>(part: &str, message: impl Into<String>) -> Result<T, RecurrenceProblem> {
    Err(RecurrenceProblem { part: part.to_owned(), message: message.into() })
}

fn whole_number(text: &str) -> Option<i64> {
    (!text.is_empty() && text.len() <= 6 && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().unwrap_or(0))
}

static UNTIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{4})([0-9]{2})([0-9]{2})(?:T[0-9]{6}Z?)?$").expect("until pattern"));

pub fn parse_recurrence(text: &str, beside: &RecurrenceBeside) -> Result<RecurrenceRule, RecurrenceProblem> {
    let mut parts: Vec<(String, String)> = Vec::new();
    for part in text.split(';') {
        let pieces: Vec<&str> = part.split('=').collect();
        let key = pieces[0];
        let value = pieces.get(1).copied();
        if value.is_none_or(str::is_empty) || pieces.len() > 2 {
            return problem(if key.is_empty() { "rule" } else { key }, format!("\"{part}\" is not a rule part such as INTERVAL=2."));
        }
        if !PARTS.contains(&key) {
            return problem(key, format!("{key} is not supported: use FREQ, INTERVAL, COUNT, UNTIL, BYDAY (weekly), BYMONTHDAY (monthly or yearly) or BYMONTH (yearly)."));
        }
        if parts.iter().any(|(k, _)| k == key) {
            return problem(key, format!("{key} is given twice."));
        }
        parts.push((key.to_owned(), value.unwrap_or("").to_owned()));
    }
    let get = |key: &str| parts.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let freq = match get("FREQ") {
        Some("DAILY") => Frequency::Daily,
        Some("WEEKLY") => Frequency::Weekly,
        Some("MONTHLY") => Frequency::Monthly,
        Some("YEARLY") => Frequency::Yearly,
        _ => return problem("FREQ", "FREQ must be DAILY, WEEKLY, MONTHLY or YEARLY."),
    };
    let interval = match whole_number(get("INTERVAL").unwrap_or("1")) {
        Some(n) if (1..=MAX_INTERVAL).contains(&n) => n,
        _ => return problem("INTERVAL", format!("INTERVAL must be a whole number from 1 to {MAX_INTERVAL}.")),
    };
    let count_text = get("COUNT");
    let rule_count = count_text.and_then(whole_number);
    if count_text.is_some() && rule_count.is_none_or(|n| n < 1) {
        return problem("COUNT", "COUNT must be a whole number from 1.");
    }
    if let Some(c) = beside.count
        && !(c.is_finite() && c.fract() == 0.0 && c >= 1.0)
    {
        return problem("COUNT", "The count must be a whole number from 1.");
    }
    if let (Some(rc), Some(c)) = (rule_count, beside.count)
        && rc as f64 != c
    {
        return problem("COUNT", format!("COUNT={rc} and the count {} disagree: give one.", js::number_string(c)));
    }
    let count = beside.count.map(|c| if c >= i64::MAX as f64 { i64::MAX } else { c as i64 }).or(rule_count);
    let mut rule_until: Option<String> = None;
    if let Some(until_text) = get("UNTIL") {
        rule_until = UNTIL.captures(until_text).map(|c| format!("{}-{}-{}", &c[1], &c[2], &c[3]));
        if !rule_until.as_deref().is_some_and(is_local_date) {
            return problem("UNTIL", "UNTIL must be a date such as 20271231.");
        }
    }
    if let Some(u) = &beside.until
        && !is_local_date(u)
    {
        return problem("UNTIL", "The end date must be a date such as 2027-12-31.");
    }
    if let (Some(ru), Some(u)) = (&rule_until, &beside.until)
        && ru != u
    {
        return problem("UNTIL", "UNTIL and the end date disagree: give one.");
    }
    let until = beside.until.clone().or(rule_until);
    if count.is_some() && until.is_some() {
        return problem("COUNT", "Give COUNT or an end date, not both.");
    }
    let mut by_day: Vec<RuleDay> = Vec::new();
    for d in get("BYDAY").unwrap_or("").split(',').filter(|d| !d.is_empty()) {
        let Some((_, day)) = DAYS.iter().find(|(name, _)| *name == d) else {
            return problem("BYDAY", format!("{d} is not a day: use MO, TU, WE, TH, FR, SA or SU."));
        };
        if !by_day.contains(day) {
            by_day.push(*day);
        }
    }
    if !by_day.is_empty() && freq != Frequency::Weekly {
        return problem("BYDAY", "BYDAY is taken only by a weekly rule.");
    }
    let mut by_month_day: Vec<i64> = Vec::new();
    for d in get("BYMONTHDAY").unwrap_or("").split(',').filter(|d| !d.is_empty()) {
        let day = match whole_number(d) {
            Some(n) if (1..=31).contains(&n) => n,
            None if d == "-1" => LAST_DAY,
            _ => return problem("BYMONTHDAY", format!("{d} is not a day of the month from 1 to 31, or -1 for the last day.")),
        };
        if !by_month_day.contains(&day) {
            by_month_day.push(day);
        }
    }
    if !by_month_day.is_empty() && !matches!(freq, Frequency::Monthly | Frequency::Yearly) {
        return problem("BYMONTHDAY", "BYMONTHDAY is taken only by a monthly or yearly rule.");
    }
    by_month_day.sort_unstable();
    let mut by_month: Vec<i64> = Vec::new();
    for m in get("BYMONTH").unwrap_or("").split(',').filter(|m| !m.is_empty()) {
        let month = match whole_number(m) {
            Some(n) if (1..=12).contains(&n) => n,
            _ => return problem("BYMONTH", format!("{m} is not a month from 1 to 12.")),
        };
        if !by_month.contains(&month) {
            by_month.push(month);
        }
    }
    if !by_month.is_empty() && freq != Frequency::Yearly {
        return problem("BYMONTH", "BYMONTH is taken only by a yearly rule.");
    }
    by_month.sort_unstable();
    if !by_month.is_empty() && !by_month_day.is_empty() && by_month.iter().all(|m| by_month_day.iter().all(|d| *d > MONTH_DAYS[(*m - 1) as usize])) {
        let dates: Vec<String> = by_month.iter().flat_map(|m| by_month_day.iter().map(move |d| format!("{d} {}", MONTHS[(*m - 1) as usize]))).collect();
        return problem("BYMONTHDAY", format!("{} never happens, so this rule never repeats: pick a day the month has.", dates.join(", ")));
    }
    Ok(RecurrenceRule { freq, interval, count, until, by_day, by_month_day, by_month, skips_short_months: beside.skips_short_months })
}

pub fn recurrence_dates(rule: &RecurrenceRule, first: &str, limit: usize) -> Result<Vec<String>, RecurrenceProblem> {
    let mut out: Vec<String> = Vec::new();
    let ends = rule.count.is_some() || rule.until.is_some();
    for date in RuleDates::new(rule, first) {
        let Some(date) = date else {
            if ends || out.len() < limit {
                return problem(if ends { "UNTIL" } else { "FREQ" }, format!("A series runs at most {RECURRENCE_YEARS} years from its start; end it sooner or repeat it more often."));
            }
            break;
        };
        if out.len() == limit {
            if ends {
                return problem(if rule.count.is_some() { "COUNT" } else { "UNTIL" }, format!("A series has at most {limit} occurrences; this rule gives more. End it sooner."));
            }
            break;
        }
        out.push(date);
    }
    if out.is_empty() {
        return problem("FREQ", "The rule gives no dates from its start.");
    }
    Ok(out)
}

pub fn next_recurrence(rule: &RecurrenceRule, start: &RecurrenceStart, from: i64) -> Option<Occurrence> {
    for date in RuleDates::new(rule, &start.date) {
        let date = date?;
        let at = recurrence_instant(&date, &start.time, &start.time_zone);
        if at >= from {
            return Some(Occurrence { date, at });
        }
    }
    None
}

fn add_years(date: &str, years: i64) -> String {
    let head = js::slice(date, 0, Some(4));
    let tail = js::slice(date, 4, None);
    let year = js::number(&head) + years as f64;
    format!("{:0>4}{tail}", js::number_string(year))
}

fn iso(year: i64, month: i64, day: i64) -> String {
    format!("{:0>4}-{:0>2}-{:0>2}", year.to_string(), month.to_string(), day.to_string())
}

struct RuleDates<'a> {
    rule: &'a RecurrenceRule,
    first: String,
    horizon: String,
    made: i64,
    done: bool,
    candidates: Candidates<'a>,
}

impl<'a> RuleDates<'a> {
    fn new(rule: &'a RecurrenceRule, first: &str) -> Self {
        Self { rule, first: first.to_owned(), horizon: add_years(first, RECURRENCE_YEARS), made: 0, done: false, candidates: Candidates::new(rule, first) }
    }
}

impl Iterator for RuleDates<'_> {
    type Item = Option<String>;

    fn next(&mut self) -> Option<Option<String>> {
        if self.done {
            return None;
        }
        loop {
            let date = self.candidates.next()?;
            if js::cmp16(&date, &self.first).is_lt() {
                continue;
            }
            if self.rule.until.as_deref().is_some_and(|u| js::cmp16(&date, u).is_gt()) || self.rule.count.is_some_and(|c| self.made >= c) {
                self.done = true;
                return None;
            }
            if js::cmp16(&date, &self.horizon).is_gt() {
                self.done = true;
                return Some(None);
            }
            self.made += 1;
            return Some(Some(date));
        }
    }
}

struct Candidates<'a> {
    rule: &'a RecurrenceRule,
    first: String,
    year: i64,
    month: i64,
    day: i64,
    start: i64,
    i: i64,
    queue: VecDeque<String>,
}

impl<'a> Candidates<'a> {
    fn new(rule: &'a RecurrenceRule, first: &str) -> Self {
        let mut pieces = first.split('-').map(|p| js::number(p) as i64);
        let year = pieces.next().unwrap_or(0);
        let month = pieces.next().unwrap_or(1);
        let day = pieces.next().unwrap_or(1);
        let start = if rule.freq == Frequency::Weekly { (weekday_of(first).unwrap_or_else(|| panic!("Invalid time value")) + 6) % 7 } else { 0 };
        Self { rule, first: first.to_owned(), year, month, day, start, i: 0, queue: VecDeque::new() }
    }

    fn fill(&mut self) {
        let rule = self.rule;
        let i = self.i;
        self.i += 1;
        match rule.freq {
            Frequency::Daily => self.queue.push_back(add_days(&self.first, i * rule.interval).into_string()),
            Frequency::Weekly => {
                let days: Vec<i64> = if rule.by_day.is_empty() { vec![self.start] } else { DAYS.iter().enumerate().filter(|(_, (_, d))| rule.by_day.contains(d)).map(|(n, _)| n as i64).collect() };
                for day in days {
                    self.queue.push_back(add_days(&self.first, i * 7 * rule.interval + day - self.start).into_string());
                }
            }
            Frequency::Monthly | Frequency::Yearly => {
                let yearly = rule.freq == Frequency::Yearly;
                let months = if yearly { 12 } else { 1 } * i * rule.interval;
                let year = self.year + (self.month - 1 + months).div_euclid(12);
                let in_year = if yearly && !rule.by_month.is_empty() { rule.by_month.clone() } else { vec![(self.month - 1 + months) % 12 + 1] };
                for month in in_year {
                    let length = js::parts(js::date_utc(year, month, 0, 0, 0, 0)).day;
                    let days = if rule.by_month_day.is_empty() { vec![self.day] } else { rule.by_month_day.clone() };
                    let mut in_month: Vec<i64> = days.into_iter().map(|d| if d == LAST_DAY || (d > length && !rule.skips_short_months) { length } else { d }).filter(|d| *d <= length).collect();
                    in_month.sort_unstable();
                    in_month.dedup();
                    if in_month.is_empty() && js::cmp16(&iso(year, month, 1), &add_years(&self.first, RECURRENCE_YEARS)).is_gt() {
                        self.queue.push_back(iso(year, month, 1));
                    }
                    for day in in_month {
                        self.queue.push_back(iso(year, month, day));
                    }
                }
            }
        }
    }
}

impl Iterator for Candidates<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        while self.queue.is_empty() {
            self.fill();
        }
        self.queue.pop_front()
    }
}

static INSTANTS: LazyLock<Mutex<HashMap<String, i64>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn recurrence_instant(date: &str, time: &str, time_zone: &str) -> i64 {
    let key = format!("{date}T{time} {time_zone}");
    if let Some(found) = INSTANTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) {
        return *found;
    }
    let at = instant_at(date, time, time_zone);
    let mut instants = INSTANTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if instants.len() >= 8192 {
        instants.clear();
    }
    instants.insert(key, at);
    at
}

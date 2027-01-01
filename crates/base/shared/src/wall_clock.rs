// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::fmt;
use std::ops::Deref;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use madops_base_schema::{self as z, Schema};

use crate::js;
use crate::locale_data;
use crate::tz::zone_named;
use crate::tz_data::TzZone;
use crate::zone_names_data::{SHORT_NAMES_EN_GB, SHORT_NAMES_EN_US};
use crate::zones_data::ZONES;

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LocalDate(String);

impl LocalDate {
    pub fn parse(text: &str) -> Option<Self> {
        is_local_date(text).then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl Deref for LocalDate {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for LocalDate {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LocalDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<LocalDate> for String {
    fn from(date: LocalDate) -> Self {
        date.0
    }
}

impl PartialEq<str> for LocalDate {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for LocalDate {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeError(pub String);

impl fmt::Display for RangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})$").expect("date pattern"));
static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([01][0-9]|2[0-3]):([0-5][0-9])(?::([0-5][0-9]))?$").expect("time pattern"));
pub(crate) const DAY_MS: i64 = 86_400_000;

fn num(text: &str) -> i64 {
    text.parse().unwrap_or(0)
}

pub fn is_local_date(text: &str) -> bool {
    let Some(m) = DATE.captures(text) else { return false };
    let (y, mo, d) = (num(&m[1]), num(&m[2]), num(&m[3]));
    let p = js::parts(js::date_utc(y, mo - 1, d, 0, 0, 0));
    p.year == y && p.month == mo && p.day == d
}

pub fn is_local_time(text: &str) -> bool {
    TIME.is_match(text)
}

pub fn local_date(text: &str) -> Result<LocalDate, RangeError> {
    LocalDate::parse(text).ok_or_else(|| RangeError(format!("\"{text}\" is not a date written YYYY-MM-DD.")))
}

#[derive(Clone, Copy, Debug)]
enum Zone {
    Named(&'static TzZone),
    Fixed(i64),
}

fn offset_zone(name: &str) -> Option<i64> {
    let mut chars = name.chars();
    let sign = match chars.next()? {
        '+' => 1,
        '-' | '\u{2212}' => -1,
        _ => return None,
    };
    let rest = chars.as_str();
    let digits = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit());
    let (hh, mm) = match rest.len() {
        2 => (rest, "00"),
        4 => (&rest[..2], &rest[2..]),
        5 if rest.as_bytes()[2] == b':' => (&rest[..2], &rest[3..]),
        _ => return None,
    };
    if !digits(hh) || !digits(mm) {
        return None;
    }
    let (h, m) = (num(hh), num(mm));
    if h > 23 || m > 59 {
        return None;
    }
    Some(sign * (h * 3600 + m * 60) * 1000)
}

fn zone_of(name: &str) -> Option<Zone> {
    if let Some(ms) = offset_zone(name) {
        return Some(Zone::Fixed(ms));
    }
    let key = name.to_ascii_lowercase();
    let at = ZONES.binary_search_by(|(k, _)| (*k).cmp(key.as_str())).ok()?;
    zone_named(ZONES[at].1).map(Zone::Named)
}

fn zone(name: &str) -> Zone {
    zone_of(name).unwrap_or_else(|| panic!("Invalid time zone specified: {name}"))
}

fn zone_offset(at: i64, zone: Zone) -> i64 {
    match zone {
        Zone::Fixed(ms) => ms,
        Zone::Named(tz) => tz.offset_seconds(at.div_euclid(1000)) * 1000,
    }
}

pub fn is_time_zone(name: &str) -> bool {
    zone_of(name).is_some()
}

pub fn time_zone_named(name: &str) -> Option<&'static str> {
    ZONES.binary_search_by(|(k, _)| (*k).cmp(name.to_ascii_lowercase().as_str())).ok().map(|i| ZONES[i].1)
}

static ZONE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_]+(/[A-Za-z0-9_+-]+)*$").expect("zone name pattern"));

pub fn is_named_time_zone(name: &str) -> bool {
    ZONE_NAME.is_match(name) && is_time_zone(name)
}

pub fn is_full_time_zone_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "utc" || (name.contains('/') && !lower.starts_with("systemv/") && is_named_time_zone(name))
}

pub const TIME_ZONE_WANTED: &str = "Give a full time zone name like Europe/London, not a short one like BST.";

pub fn time_zone() -> Schema {
    z::string().refine(|v| v.as_str().is_some_and(is_full_time_zone_name), TIME_ZONE_WANTED)
}

pub fn known_time_zone() -> Schema {
    z::string().refine(|v| v.as_str().is_some_and(is_named_time_zone), TIME_ZONE_WANTED)
}

pub(crate) fn wall_at(at: i64, name: &str) -> i64 {
    let second = at.div_euclid(1000) * 1000;
    let p = js::parts(second + zone_offset(second, zone(name)));
    let year = if p.year <= 0 { 1 - p.year } else { p.year };
    js::date_utc(year, p.month - 1, p.day, p.hour, p.minute, p.second) + (at - second)
}

const EARLIEST_OFFSET: i64 = -58_979_923_200_000;
const LATEST_OFFSET: i64 = 253_402_214_400_000;

pub fn moment_in_words(at: i64, zone: &str, country: Option<&str>) -> String {
    let weekday = WEEKDAYS[js::parts(wall_at(at, zone)).weekday as usize % 7];
    format!("{weekday}, {} at {}", long_day(date_of(at, zone).as_str(), country), time_in_words(at, zone, clock_of(country).unwrap_or(Clock::H24)))
}

fn gmt_name(offset_seconds: i64) -> String {
    if offset_seconds == 0 {
        return "GMT".to_owned();
    }
    let all = offset_seconds.abs();
    let (h, m, s) = (all / 3600, all % 3600 / 60, all % 60);
    let sign = if offset_seconds < 0 { '-' } else { '+' };
    match (m, s) {
        (0, 0) => format!("GMT{sign}{h}"),
        (_, 0) => format!("GMT{sign}{h}:{m:02}"),
        _ => format!("GMT{sign}{h}:{m:02}:{s:02}"),
    }
}

pub fn short_zone_name(at: i64, name: &str, locale: &str) -> Option<String> {
    let table = match locale.to_ascii_lowercase().as_str() {
        "en" | "en-us" => SHORT_NAMES_EN_US,
        "en-gb" => SHORT_NAMES_EN_GB,
        _ => return None,
    };
    let zone = zone_of(name)?;
    let offset = offset_at(at, name).div_euclid(1000);
    let Zone::Named(_) = zone else { return Some(if offset == 0 && at < 0 { "GMT+0".to_owned() } else { gmt_name(offset) }) };
    let canonical = time_zone_named(name)?;
    let named = table
        .binary_search_by(|(zone, _)| (*zone).cmp(canonical))
        .ok()
        .and_then(|i| table[i].1.iter().rev().find(|(from, _)| *from <= at))
        .and_then(|(_, names)| names.iter().find(|(o, _)| i64::from(*o) == offset).map(|(_, n)| (*n).to_owned()));
    Some(named.unwrap_or_else(|| gmt_name(offset)))
}

pub fn usual_zone_name(at: i64, name: &str) -> String {
    let named = |locale| short_zone_name(at, name, locale);
    let by_offset = |said: &String| said.starts_with("GMT") && said.len() > 3;
    named("en-US").filter(|said| !by_offset(said)).or_else(|| named("en-GB")).unwrap_or_else(|| name.to_owned())
}

pub fn offset_at(at: i64, name: &str) -> i64 {
    if !(EARLIEST_OFFSET..=LATEST_OFFSET).contains(&at) {
        return wall_at(at, name) - at;
    }
    if name == "UTC" {
        return 0;
    }
    zone_offset(at, zone(name))
}

pub fn date_of(at: i64, name: &str) -> LocalDate {
    LocalDate(js::iso_date(wall_at(at, name)))
}

fn utc_midnight(date: &str) -> i64 {
    js::parse_iso_midnight(date).unwrap_or_else(|| panic!("Invalid time value"))
}

fn date_at(at: i64) -> LocalDate {
    if js::iso_string(at).is_none() {
        panic!("Invalid time value");
    }
    LocalDate(js::iso_date(at))
}

pub fn add_days(date: &str, days: i64) -> LocalDate {
    date_at(utc_midnight(date) + days * DAY_MS)
}

pub fn add_months(date: &str, months: i64) -> LocalDate {
    let d = js::parts(utc_midnight(date));
    let first = js::parts(js::date_utc(d.year, d.month - 1 + months, 1, 0, 0, 0));
    let last = js::parts(js::date_utc(first.year, first.month, 0, 0, 0, 0)).day;
    date_at(js::date_utc(first.year, first.month - 1, d.day.min(last), 0, 0, 0))
}

pub fn months_after(anchor: i64, months: i64) -> i64 {
    let date = date_of(anchor, "UTC");
    utc_midnight(&add_months(&date, months)) + (anchor - utc_midnight(&date))
}

pub fn weekday_of(date: &str) -> Option<i64> {
    js::parse_iso_midnight(date).map(|at| js::parts(at).weekday)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalUnit {
    Day,
    Week,
    Month,
}

pub fn first_date_of(date: &str, unit: LocalUnit, week_starts_on: i64) -> LocalDate {
    match unit {
        LocalUnit::Day => LocalDate(date.to_owned()),
        LocalUnit::Week => add_days(date, -((weekday_of(date).unwrap_or_else(|| panic!("Invalid time value")) - week_starts_on + 7) % 7)),
        LocalUnit::Month => LocalDate(format!("{}-01", js::slice(date, 0, Some(7)))),
    }
}

pub fn next_first_date(date: &str, unit: LocalUnit, week_starts_on: i64) -> LocalDate {
    let first = first_date_of(date, unit, week_starts_on);
    match unit {
        LocalUnit::Day => add_days(&first, 1),
        LocalUnit::Week => add_days(&first, 7),
        LocalUnit::Month => add_months(&first, 1),
    }
}

fn candidates(wall: i64, name: &str, before: i64, after: i64) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::with_capacity(2);
    for t in [wall - before, wall - after] {
        if !out.contains(&t) && wall_at(t, name) == wall {
            out.push(t);
        }
    }
    out.sort_unstable();
    out
}

fn wall_of(date: &str, time: &str) -> i64 {
    let Some(m) = TIME.captures(time) else { panic!("\"{time}\" is not a time written HH:MM or HH:MM:SS.") };
    let seconds = num(&m[1]) * 3600 + num(&m[2]) * 60 + m.get(3).map_or(0, |s| num(s.as_str()));
    utc_midnight(date) + seconds * 1000
}

pub fn try_instant_at(date: &str, time: &str, name: &str) -> Result<i64, RangeError> {
    if !TIME.is_match(time) {
        return Err(RangeError(format!("\"{time}\" is not a time written HH:MM or HH:MM:SS.")));
    }
    Ok(instant_at(date, time, name))
}

pub fn instant_at(date: &str, time: &str, name: &str) -> i64 {
    let wall = wall_of(date, time);
    let before = offset_at(wall - DAY_MS, name);
    let after = offset_at(wall + DAY_MS, name);
    if before == after {
        return wall - before;
    }
    candidates(wall, name, before, after).first().copied().unwrap_or(wall - before)
}

pub fn start_of_day(date: &str, name: &str) -> i64 {
    let wall = utc_midnight(date);
    let before = offset_at(wall - DAY_MS, name);
    let after = offset_at(wall + DAY_MS, name);
    if let Some(first) = candidates(wall, name, before, after).first() {
        return *first;
    }
    let mut lo = (wall - after).div_euclid(1000);
    let mut hi = -(-(wall - before)).div_euclid(1000);
    while hi - lo > 1 {
        let mid = (lo + hi).div_euclid(2);
        if wall_at(mid * 1000, name) >= wall {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi * 1000
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Period {
    pub from: i64,
    pub to: i64,
}

pub fn period_of(date: &str, unit: LocalUnit, name: &str, week_starts_on: i64) -> Period {
    Period { from: start_of_day(&first_date_of(date, unit, week_starts_on), name), to: start_of_day(&next_first_date(date, unit, week_starts_on), name) }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatesWithin {
    pub first: LocalDate,
    pub after_last: LocalDate,
}

pub fn dates_within(from: i64, to: i64, name: &str) -> DatesWithin {
    let first_on_or_after = |at: i64| {
        let date = date_of(at, name);
        if start_of_day(&date, name) < at { add_days(&date, 1) } else { date }
    };
    DatesWithin { first: first_on_or_after(from), after_last: first_on_or_after(to) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenHours<'a> {
    pub opens: &'a str,
    pub closes: &'a str,
}

pub const DEFAULT_SEND_HOURS: OpenHours<'static> = OpenHours { opens: "09:00", closes: "20:00" };

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub fn in_words(at: i64, zone: &str) -> String {
    let p = js::parts(wall_at(at, zone));
    format!("{} {} {} {} at {:02}:{:02} ({zone} time)", WEEKDAYS[p.weekday as usize % 7], p.day, MONTHS[(p.month as usize).saturating_sub(1) % 12], p.year, p.hour, p.minute)
}

pub fn day_in_words(date: &str) -> String {
    let p = js::parts(start_of_day(date, "UTC"));
    format!("{} {} {}", WEEKDAYS[p.weekday as usize % 7], p.day, MONTHS[(p.month as usize).saturating_sub(1) % 12])
}

pub fn time_in_words(at: i64, zone: &str, clock: Clock) -> String {
    let p = js::parts(wall_at(at, zone));
    match clock {
        Clock::H12 => format!("{}:{:02} {}", (p.hour + 11) % 12 + 1, p.minute, if p.hour < 12 { "AM" } else { "PM" }),
        Clock::H24 => format!("{:02}:{:02}", p.hour, p.minute),
    }
}

pub fn long_day(date: &str, country: Option<&str>) -> String {
    let day: String = date.chars().take(10).collect();
    if !is_local_date(&day) {
        return String::new();
    }
    let p = js::parts(utc_midnight(&day));
    let month = MONTHS[(p.month as usize).saturating_sub(1) % 12];
    if date_order_of(country) == Some(DateOrder::Mdy) { format!("{month} {}, {}", p.day, p.year) } else { format!("{} {month} {}", p.day, p.year) }
}

pub fn shut_until(window: Option<OpenHours<'_>>, quiet: &HashSet<String>, name: &str, now: i64, days: Option<&HashSet<i64>>) -> Option<i64> {
    let closed = |date: &LocalDate| quiet.contains(date.as_str()) || days.is_some_and(|d| !d.is_empty() && !weekday_of(date).is_some_and(|w| d.contains(&w)));
    let today = date_of(now, name);
    if !closed(&today) {
        let window = window?;
        let opens = instant_at(&today, window.opens, name);
        if now < opens {
            return Some(opens);
        }
        if now < instant_at(&today, window.closes, name) {
            return None;
        }
    }
    let mut day = add_days(&today, 1);
    let mut i = 0;
    while i < 366 && closed(&day) {
        day = add_days(&day, 1);
        i += 1;
    }
    Some(instant_at(&day, window.unwrap_or(DEFAULT_SEND_HOURS).opens, name))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaysThenHours {
    pub days: i64,
    pub hours: i64,
}

pub fn days_then_hours(start: i64, end: i64, name: &str, by_day: bool) -> DaysThenHours {
    let mut days = 0;
    let mut from = start;
    if by_day {
        let date = date_of(start, name);
        let time = js::iso_string(wall_at(start, name)).map(|s| js::slice(&s, 11, Some(16))).unwrap_or_else(|| panic!("Invalid time value"));
        let day_at = |n: i64| instant_at(&add_days(&date, n), &time, name);
        days = 0.max((end - start).div_euclid(DAY_MS) - 1);
        while day_at(days + 1) <= end {
            days += 1;
        }
        from = if days == 0 { start } else { day_at(days) };
    }
    let span = end - from;
    let hours = if span <= 0 { 0 } else { -(-span).div_euclid(3_600_000) };
    DaysThenHours { days, hours: hours.max(0) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Clock {
    #[serde(rename = "12h")]
    H12,
    #[serde(rename = "24h")]
    H24,
}

impl Clock {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::H12 => "12h",
            Self::H24 => "24h",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DateOrder {
    Dmy,
    Mdy,
    Ymd,
}

impl DateOrder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dmy => "dmy",
            Self::Mdy => "mdy",
            Self::Ymd => "ymd",
        }
    }
}

fn country_row(country: Option<&str>) -> Option<&'static locale_data::Country> {
    let c = country?;
    if c.len() != 2 || !c.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    locale_data::COUNTRIES.binary_search_by(|row| row.code.cmp(c)).ok().map(|i| &locale_data::COUNTRIES[i])
}

pub fn clock_of(country: Option<&str>) -> Option<Clock> {
    country_row(country).and_then(|r| match r.clock {
        12 => Some(Clock::H12),
        24 => Some(Clock::H24),
        _ => None,
    })
}

pub fn date_order_of(country: Option<&str>) -> Option<DateOrder> {
    country_row(country).and_then(|r| match r.date_order {
        "dmy" => Some(DateOrder::Dmy),
        "mdy" => Some(DateOrder::Mdy),
        "ymd" => Some(DateOrder::Ymd),
        _ => None,
    })
}

pub fn business_locale(language: Option<&str>, country: Option<&str>) -> Option<String> {
    let c = country?;
    if c.len() != 2 || !c.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let lowered = js::trim(language.unwrap_or("")).to_lowercase();
    let base = lowered.split('-').next().unwrap_or("");
    let base = if (2..=3).contains(&base.len()) && base.bytes().all(|b| b.is_ascii_lowercase()) { base } else { "en" };
    Some(locale_data::canonical_locale(base, c))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Written {
    Date(LocalDate),
    Ambiguous,
}

fn split_date(value: &str, year_first: bool) -> Option<(&str, &str, &str)> {
    let b = value.as_bytes();
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let sep = if year_first { *b.get(4)? } else { *b.iter().find(|c| !c.is_ascii_digit())? };
    if !matches!(sep, b'-' | b'/' | b'.') {
        return None;
    }
    let parts: Vec<&str> = value.split(char::from(sep)).collect();
    let [a, m, d] = parts.as_slice() else { return None };
    if !all_digits(a) || !all_digits(m) || !all_digits(d) {
        return None;
    }
    let ok = if year_first { a.len() == 4 && (1..=2).contains(&m.len()) && (1..=2).contains(&d.len()) } else { (1..=2).contains(&a.len()) && (1..=2).contains(&m.len()) && d.len() == 4 };
    ok.then_some((a, m, d))
}

pub fn written_date(text: &str, order: Option<DateOrder>) -> Option<Written> {
    let value = js::trim(text);
    let iso = |y: &str, m: &str, d: &str| LocalDate::parse(&format!("{y}-{m:0>2}-{d:0>2}"));
    if let Some((y, m, d)) = split_date(value, true) {
        return iso(y, m, d).map(Written::Date);
    }
    let (first, second, year) = split_date(value, false)?;
    let day_first = iso(year, second, first);
    let month_first = iso(year, first, second);
    match order {
        Some(DateOrder::Dmy) => return day_first.map(Written::Date),
        Some(DateOrder::Mdy) => return month_first.map(Written::Date),
        _ => {}
    }
    if let (Some(a), Some(b)) = (&day_first, &month_first)
        && a != b
    {
        return Some(Written::Ambiguous);
    }
    day_first.or(month_first).map(Written::Date)
}

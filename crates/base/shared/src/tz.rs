// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::tz_data::{TZ_NAMES, TZ_ZONES, TzZone};

pub(crate) fn zone_named(name: &str) -> Option<&'static TzZone> {
    let at = TZ_NAMES.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
    TZ_ZONES.get(usize::from(TZ_NAMES[at].1))
}

impl TzZone {
    pub(crate) fn offset_seconds(&'static self, at: i64) -> i64 {
        let fallback = || i64::from(self.offsets.first().copied().unwrap_or(0));
        let Some(&last) = self.at.last() else {
            return rule_of(self.rule).map_or_else(fallback, |rule| rule.offset_at(at));
        };
        if at >= last {
            if let Some(rule) = rule_of(self.rule) {
                return rule.offset_at(at);
            }
        }
        match self.at.partition_point(|t| *t <= at) {
            0 => fallback(),
            n => self.kind.get(n - 1).and_then(|k| self.offsets.get(usize::from(*k))).map_or_else(fallback, |o| i64::from(*o)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Day {
    Julian(i64),
    Zero(i64),
    Week { month: i64, week: i64, weekday: i64 },
}

#[derive(Clone, Copy, Debug)]
struct Change {
    day: Day,
    time: i64,
}

#[derive(Clone, Copy, Debug)]
struct Rule {
    std: i64,
    dst: Option<(i64, Change, Change)>,
}

static RULES: LazyLock<HashMap<&'static str, Option<Rule>>> = LazyLock::new(|| TZ_ZONES.iter().map(|z| (z.rule, parse_rule(z.rule))).collect());

fn rule_of(text: &'static str) -> Option<Rule> {
    if text.is_empty() {
        return None;
    }
    RULES.get(text).copied().flatten()
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.at += 1;
            return true;
        }
        false
    }

    fn name(&mut self) -> Option<()> {
        if self.eat(b'<') {
            while self.peek()? != b'>' {
                self.at += 1;
            }
            self.at += 1;
            return Some(());
        }
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
            self.at += 1;
        }
        (self.at - start >= 3).then_some(())
    }

    fn number(&mut self) -> Option<i64> {
        let start = self.at;
        let mut value = 0i64;
        while let Some(b) = self.peek().filter(u8::is_ascii_digit) {
            value = value * 10 + i64::from(b - b'0');
            self.at += 1;
        }
        (self.at > start).then_some(value)
    }

    fn clock(&mut self) -> Option<i64> {
        let sign = if self.eat(b'-') {
            -1
        } else {
            self.eat(b'+');
            1
        };
        let mut seconds = self.number()? * 3600;
        if self.eat(b':') {
            seconds += self.number()? * 60;
            if self.eat(b':') {
                seconds += self.number()?;
            }
        }
        Some(sign * seconds)
    }

    fn change(&mut self) -> Option<Change> {
        let day = if self.eat(b'M') {
            let month = self.number()?;
            self.eat(b'.').then_some(())?;
            let week = self.number()?;
            self.eat(b'.').then_some(())?;
            Day::Week { month, week, weekday: self.number()? }
        } else if self.eat(b'J') {
            Day::Julian(self.number()?)
        } else {
            Day::Zero(self.number()?)
        };
        let time = if self.eat(b'/') { self.clock()? } else { 7200 };
        Some(Change { day, time })
    }
}

fn parse_rule(text: &str) -> Option<Rule> {
    let mut r = Reader { text: text.as_bytes(), at: 0 };
    r.name()?;
    let std = -r.clock()?;
    if r.peek().is_none() {
        return Some(Rule { std, dst: None });
    }
    r.name()?;
    let dst = if matches!(r.peek(), Some(b',') | None) { std + 3600 } else { -r.clock()? };
    if !r.eat(b',') {
        return Some(Rule { std, dst: None });
    }
    let start = r.change()?;
    r.eat(b',').then_some(())?;
    let end = r.change()?;
    r.peek().is_none().then_some(Rule { std, dst: Some((dst, start, end)) })
}

fn leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn year_of(seconds: i64) -> i64 {
    let days = seconds.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + i64::from(month <= 2)
}

fn month_days(year: i64, month: i64) -> i64 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn day_of(year: i64, day: Day) -> i64 {
    let first = days_from_civil(year, 1, 1);
    match day {
        Day::Julian(n) => first + n - 1 + i64::from(leap(year) && n >= 60),
        Day::Zero(n) => first + n,
        Day::Week { month, week, weekday } => {
            let start = days_from_civil(year, month, 1);
            let first_weekday = (start + 4).rem_euclid(7);
            let mut day = 1 + (weekday - first_weekday).rem_euclid(7) + (week - 1) * 7;
            while day > month_days(year, month) {
                day -= 7;
            }
            start + day - 1
        }
    }
}

impl Rule {
    fn offset_at(&self, at: i64) -> i64 {
        let Some((dst, start, end)) = self.dst else { return self.std };
        let year = year_of(at + self.std);
        let mut changes: Vec<(i64, i64)> = Vec::with_capacity(8);
        for y in year - 2..=year + 1 {
            changes.push((day_of(y, start.day) * 86_400 + start.time - self.std, dst));
            changes.push((day_of(y, end.day) * 86_400 + end.time - dst, self.std));
        }
        changes.sort_by_key(|(t, _)| *t);
        changes.iter().rev().find(|(t, _)| *t <= at).map_or(self.std, |(_, offset)| *offset)
    }
}

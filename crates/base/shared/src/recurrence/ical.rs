// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::js::{self, civil_from_days, days_from_civil, make_day};

const DAY: i64 = 86_400;
const UNIT: [i64; 3] = [3600, 60, 1];

#[derive(Default, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum Frequency {
    #[default]
    Yearly,
    Monthly,
    Weekly,
    Daily,
    Hourly,
    Minutely,
    Secondly,
}

#[derive(Default)]
struct Rule {
    freq: Frequency,
    interval: i64,
    start: i64,
    until: Option<i64>,
    count: Option<i64>,
    week_start: i64,
    months: Vec<i64>,
    weeks: Vec<i64>,
    year_days: Vec<i64>,
    month_days: Vec<i64>,
    weekdays: Vec<i64>,
    ordinals: Vec<(i64, i64)>,
    times: [Vec<i64>; 3],
    positions: Vec<i64>,
    easter: Option<i64>,
}

fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

fn day_number(name: &str) -> Option<i64> {
    super::DAYS.iter().position(|(key, _)| *key == name).map(|n| n as i64)
}

fn numbers(text: &str) -> Option<Vec<i64>> {
    text.split(',').map(|v| v.parse::<i32>().ok().map(i64::from)).collect()
}

fn instant(text: &str) -> Option<i64> {
    let date = match text.len() {
        8 => format!("{text}T000000"),
        15 => text.to_owned(),
        16 => text.strip_suffix('Z')?.to_owned(),
        _ => return None,
    };
    if !date.bytes().enumerate().all(|(i, c)| if i == 8 { c == b'T' } else { c.is_ascii_digit() }) {
        return None;
    }
    let field = |i: usize| date[i..i + 2].parse::<i64>().ok();
    Some(js::date_utc(date[..4].parse().ok()?, field(4)? - 1, field(6)?, field(9)?, field(11)?, field(13)?))
}

impl Rule {
    fn parse(text: &str, start: i64) -> Option<Self> {
        let mut rule = Rule { start, interval: 1, ..Default::default() };
        let text = js::trim(text);
        let text = match text.split_once(':') {
            Some((name, rule)) if name.eq_ignore_ascii_case("RRULE") => rule,
            Some(_) => return None,
            None => text,
        };
        let mut byday = None;
        for pair in text.split(';') {
            let (name, value) = pair.split_once('=')?;
            match name.to_ascii_uppercase().as_str() {
                "FREQ" => {
                    rule.freq = match value.to_ascii_uppercase().as_str() {
                        "YEARLY" => Frequency::Yearly,
                        "MONTHLY" => Frequency::Monthly,
                        "WEEKLY" => Frequency::Weekly,
                        "DAILY" => Frequency::Daily,
                        "HOURLY" => Frequency::Hourly,
                        "MINUTELY" => Frequency::Minutely,
                        "SECONDLY" => Frequency::Secondly,
                        _ => return None,
                    }
                }
                "UNTIL" => rule.until = Some(instant(value)?),
                "DTSTART" => rule.start = instant(value)?,
                "TZID" => (),
                "COUNT" => rule.count = value.parse().ok().filter(|n| *n >= 0),
                "INTERVAL" => rule.interval = i64::from(value.parse::<i32>().ok()?),
                "WKST" => rule.week_start = day_number(&value.to_ascii_uppercase()).unwrap_or(0),
                "BYMONTH" => rule.months = numbers(value)?,
                "BYWEEKNO" => rule.weeks = numbers(value)?,
                "BYYEARDAY" => rule.year_days = numbers(value)?,
                "BYMONTHDAY" => rule.month_days = numbers(value)?,
                "BYDAY" | "BYWEEKDAY" => byday = Some(value),
                "BYHOUR" => rule.times[0] = numbers(value)?,
                "BYMINUTE" => rule.times[1] = numbers(value)?,
                "BYSECOND" => rule.times[2] = numbers(value)?,
                "BYSETPOS" => rule.positions = numbers(value)?,
                "BYEASTER" => rule.easter = Some(i64::from(value.parse::<i32>().ok()?)),
                _ => return None,
            }
        }
        if rule.interval < 0 || rule.positions.iter().any(|p| *p == 0 || p.abs() > 366) {
            return None;
        }
        if rule.easter.is_some() {
            rule.freq = Frequency::Yearly;
        }
        let first = js::parts(rule.start);
        if let Some(days) = byday {
            for entry in days.split(',') {
                let (prefix, name) = entry.split_at_checked(entry.len().checked_sub(2)?)?;
                let day = day_number(name)?;
                if !prefix.is_empty() {
                    let ordinal = prefix.parse::<i64>().ok()?;
                    if ordinal == 0 || prefix.trim_start_matches(['+', '-']).len() > 2 {
                        return None;
                    }
                    if rule.freq <= Frequency::Monthly {
                        rule.ordinals.push((day, ordinal));
                        continue;
                    }
                }
                rule.weekdays.push(day);
            }
        } else if rule.weeks.is_empty() && rule.year_days.is_empty() && rule.month_days.is_empty() && rule.easter.is_none() {
            if rule.freq == Frequency::Yearly && rule.months.is_empty() {
                rule.months.push(first.month);
            }
            match rule.freq {
                Frequency::Yearly | Frequency::Monthly => rule.month_days.push(first.day),
                Frequency::Weekly => rule.weekdays.push((first.weekday + 6) % 7),
                _ => (),
            }
        }
        let expand = rule.axis().map_or(0, |i| i + 1);
        for (axis, value) in [first.hour, first.minute, first.second].into_iter().enumerate().skip(expand) {
            let times = &mut rule.times[axis];
            if times.is_empty() {
                times.push(value);
            } else if rule.freq > Frequency::Daily {
                times.sort_unstable();
            }
        }
        Some(rule)
    }

    fn axis(&self) -> Option<usize> {
        match self.freq {
            Frequency::Hourly => Some(0),
            Frequency::Minutely => Some(1),
            Frequency::Secondly => Some(2),
            _ => None,
        }
    }

    fn week_one(&self, year: i64) -> i64 {
        let jan4 = days_from_civil(year, 1, 4);
        jan4 - (weekday(jan4) - self.week_start).rem_euclid(7)
    }

    fn week_matches(&self, year: i64, day: i64) -> bool {
        let first = self.week_one(year);
        let next = self.week_one(year + 1);
        if day < first {
            let previous = self.week_one(year - 1);
            let span = if previous < days_from_civil(year - 1, 1, 1) {
                days_from_civil(year, 1, 1) - previous
            } else {
                days_from_civil(year + 1, 1, 1) - first
            };
            return self.weeks.contains(&-1) || self.weeks.contains(&(52 + i64::from(span % 7 >= 4)));
        }
        if day >= next {
            return self.weeks.contains(&1);
        }
        matches_index(&self.weeks, day - first, next - first, 7)
    }

    fn accepts(&self, period_year: i64, day: i64) -> bool {
        let (year, month, date) = civil_from_days(day);
        let dow = weekday(day);
        if !matches(&self.months, month) || !matches(&self.weekdays, dow) || (!self.weeks.is_empty() && !self.week_matches(period_year, day)) {
            return false;
        }
        let jan1 = days_from_civil(year, 1, 1);
        let year_length = days_from_civil(year + 1, 1, 1) - jan1;
        let month_length = make_day(year, month, 1) - (day - date + 1);
        if !matches_index(&self.month_days, date - 1, month_length, 1) || !matches_index(&self.year_days, day - jan1, year_length, 1) {
            return false;
        }
        if !self.ordinals.is_empty() {
            let (index, length) =
                if self.freq == Frequency::Yearly && self.months.is_empty() { (day - jan1, year_length) } else { (date - 1, month_length) };
            if !self.ordinals.iter().any(|&(d, n)| d == dow && (n == index / 7 + 1 || n == (index - length).div_euclid(7))) {
                return false;
            }
        }
        self.easter.is_none_or(|offset| day == easter_sunday(year) + offset)
    }

    fn tick_matches(&self, tick: i64, axis: usize) -> bool {
        let second = (tick * UNIT[axis]).rem_euclid(DAY);
        let fields = [second / 3600, second / 60 % 60, second % 60];
        (0..=axis).all(|i| matches(&self.times[i], fields[i]))
    }

    fn next_tick(&self, mut tick: i64, amount: i64, axis: usize) -> Option<i64> {
        if self.times[..=axis].iter().all(Vec::is_empty) {
            return Some(tick + amount);
        }
        for _ in 0..DAY / UNIT[axis] {
            let carry = (tick.rem_euclid(60) + amount) / 60;
            if axis == 0 || carry == 0 {
                tick += amount;
            } else {
                tick = self.next_tick(tick.div_euclid(60), carry, axis - 1)? * 60 + (tick + amount).rem_euclid(60);
            }
            if self.tick_matches(tick, axis) {
                return Some(tick);
            }
        }
        None
    }

    fn offset(&self, mut index: i64) -> i64 {
        let [hours, minutes, seconds] = &self.times;
        if self.freq == Frequency::Secondly {
            return 0;
        }
        let second_count = seconds.len() as i64;
        if self.freq == Frequency::Minutely {
            return seconds[index as usize];
        }
        let minute_index = index / second_count;
        let minute_count = minutes.len() as i64;
        let minute = minutes[(minute_index % minute_count) as usize];
        let hour = if self.freq == Frequency::Hourly {
            let first = minutes.partition_point(|&v| v < minute) as i64;
            let repeats = minutes.partition_point(|&v| v <= minute) as i64 - first;
            index = (index - first * second_count) / repeats;
            0
        } else {
            hours[(minute_index / minute_count) as usize]
        };
        hour * 3600 + minute * 60 + seconds[(index % second_count) as usize]
    }

    fn expand(&self, from: i64, to: i64) -> Option<Vec<i64>> {
        let mut out = Vec::new();
        let mut remaining = self.count.unwrap_or(i64::MAX);
        let end = self.until.unwrap_or(to).min(to);
        if self.interval == 0 || remaining == 0 || from > end || self.start > end {
            return Some(out);
        }
        let first_day = self.start.div_euclid(DAY * 1000);
        let (year, month, _) = civil_from_days(first_day);
        let axis = self.axis();
        let unit = axis.map_or(DAY, |i| UNIT[i]);
        let mut tick = match self.freq {
            Frequency::Yearly => days_from_civil(year, 1, 1),
            Frequency::Monthly => days_from_civil(year, month, 1),
            _ => self.start.div_euclid(1000 * unit),
        };
        let first_tick = tick;
        let times = &self.times[axis.map_or(0, |i| i + 1)..];
        let size = times.iter().try_fold(1i64, |n, list| n.checked_mul(list.len() as i64))?;
        if let Some(i) = axis
            && self.times[..i].iter().all(Vec::is_empty)
            && (self.count.is_none()
                || (self.times[i].is_empty()
                    && self.months.is_empty()
                    && self.weeks.is_empty()
                    && self.weekdays.is_empty()
                    && self.month_days.is_empty()
                    && self.year_days.is_empty()
                    && self.positions.is_empty()
                    && size == 1
                    && self.offset(0) == self.start.div_euclid(1000).rem_euclid(unit)
                    && self.start % 1000 == 0))
        {
            let max_offset: i64 =
                times.iter().rev().zip(UNIT.iter().rev()).map(|(list, scale)| list.iter().max().copied().unwrap_or(0) * scale).sum();
            let earliest = (from.div_euclid(1000) - max_offset).div_euclid(unit);
            let skipped = (earliest - tick).max(0) / self.interval;
            if remaining <= skipped {
                return Some(out);
            }
            remaining -= skipped;
            tick += skipped * self.interval;
        }
        let mut days = Vec::new();
        let mut selected = Vec::new();
        while tick <= end.div_euclid(unit * 1000) {
            let day = tick.div_euclid(DAY / unit);
            let (year, month, _) = civil_from_days(day);
            if year > 9999 {
                break;
            }
            let after = match self.freq {
                Frequency::Yearly => days_from_civil(year + 1, 1, 1),
                Frequency::Monthly => make_day(year, month, 1),
                Frequency::Weekly => day + 7 - (weekday(day) - self.week_start).rem_euclid(7),
                _ => day + 1,
            };
            days.clear();
            days.extend((day..after).filter(|&d| self.accepts(year, d)));
            let matches_time = axis.is_none_or(|i| self.tick_matches(tick, i));
            if !days.is_empty() && (matches_time || tick == first_tick) {
                let slots = if matches_time { size } else { 0 };
                let base = tick.rem_euclid(DAY / unit) * unit;
                let ms = if axis.is_none() || tick == first_tick { self.start % 1000 } else { 0 };
                let candidate = |index: i64| {
                    if slots == 0 {
                        return day * DAY * 1000;
                    }
                    let at = days[index.div_euclid(slots).max(0) as usize];
                    let second = base + self.offset(index.rem_euclid(slots));
                    (at * DAY + second) * 1000 + ms
                };
                let total = slots.checked_mul(days.len() as i64)?;
                let mut take = |at| {
                    if at > end {
                        return false;
                    }
                    if at >= self.start {
                        if at >= from {
                            out.push(at);
                        }
                        remaining -= 1;
                    }
                    remaining > 0
                };
                let more = if self.positions.is_empty() {
                    (0..total).all(|i| take(candidate(i)))
                } else {
                    selected.clear();
                    for &position in &self.positions {
                        selected.push((position <= total).then(|| candidate(if position > 0 { position - 1 } else { total + position })));
                    }
                    sort_positions(&mut selected);
                    selected.iter().copied().flatten().all(take)
                };
                if !more {
                    break;
                }
            }
            tick = match self.freq {
                Frequency::Yearly => days_from_civil(year + self.interval, 1, 1),
                Frequency::Monthly => make_day(year, month - 1 + self.interval, 1),
                Frequency::Weekly => after + (self.interval - 1) * 7,
                Frequency::Daily => day + self.interval,
                _ => {
                    if days.is_empty() {
                        tick += ((day + 1) * (DAY / unit) - tick - 1) / self.interval * self.interval;
                    }
                    let Some(next) = self.next_tick(tick, self.interval, axis?) else { break };
                    next
                }
            };
        }
        Some(out)
    }
}

fn sort_positions(dates: &mut [Option<i64>]) {
    if dates.len() < 2 || dates.len() >= 64 || dates.iter().all(Option::is_some) {
        dates.sort_unstable();
        return;
    }
    let earlier = |a: Option<i64>, b| a.zip(b).is_some_and(|(x, y)| x < y);
    let descending = earlier(dates[1], dates[0]);
    let mut run = 2;
    while run < dates.len() && earlier(dates[run], dates[run - 1]) == descending {
        run += 1;
    }
    if descending {
        dates[..run].reverse();
    }
    for i in run..dates.len() {
        let mut lo = 0;
        let mut hi = i;
        while lo < hi {
            let mid = (lo + hi) / 2;
            if earlier(dates[i], dates[mid]) {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        dates[lo..=i].rotate_right(1);
    }
}

fn matches(values: &[i64], value: i64) -> bool {
    values.is_empty() || values.contains(&value)
}

fn matches_index(values: &[i64], index: i64, length: i64, unit: i64) -> bool {
    values.is_empty() || values.contains(&(index / unit + 1)) || values.contains(&(index / unit - length / unit))
}

fn easter_sunday(year: i64) -> i64 {
    let century = year / 100;
    let lunar = year % 19;
    let epact = (century - century / 4 - (8 * century + 13) / 25 + 19 * lunar + 15).rem_euclid(30);
    let moon = epact - i64::from(epact == 29 || (epact == 28 && lunar >= 11));
    let full = days_from_civil(year, 3, 21) + moon;
    full + 7 - (weekday(full) + 1) % 7
}

pub fn rrule_between(text: &str, start: i64, from: i64, to: i64) -> Option<Vec<i64>> {
    if [start, from, to].iter().any(|v| v.unsigned_abs() > js::MAX_TIME as u64) {
        return None;
    }
    Rule::parse(text, start)?.expand(from, to)
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use madops_base::error::Error;
use madops_base::identity::crypto::sha256_hex;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::seams::calendar_providers::OurEvent;
use madops_base::shared::js::{date_utc, is_space, trim};
use madops_base::shared::recurrence::rrule_between;
use madops_base::shared::wall_clock::{is_time_zone, local_date, start_of_day, try_instant_at};
use regex::{Captures, Regex};

use crate::Result;

const DAY: i64 = 86_400_000;

pub fn utc(at: i64) -> String {
    let text = iso_ms(at);
    format!("{}Z", text.split('.').next().unwrap_or_default().replace(['-', ':'], ""))
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace("\r\n", "\n").replace('\n', "\\n").replace(',', "\\,").replace(';', "\\;")
}

fn fold(line: String) -> String {
    if line.len() <= 75 {
        return line;
    }
    let mut bytes = 0;
    let mut out = String::new();
    for c in line.chars() {
        if bytes + c.len_utf8() > 75 {
            if bytes == 72 && c.len_utf8() == 4 {
                out.push_str("\u{FFFD}\r\n \u{FFFD}");
                bytes = 4;
                continue;
            }
            out.push_str("\r\n ");
            bytes = 1;
        }
        out.push(c);
        bytes += c.len_utf8();
    }
    out
}

pub fn vevent(event: &OurEvent, now: i64) -> Result<String> {
    let time = |s: &str| date_parse(s).map(utc).ok_or_else(|| Error::other("Invalid time value"));
    let start = time(&event.start)?;
    let end = time(&event.end)?;
    let mut lines = vec![
        "BEGIN:VCALENDAR".into(),
        "VERSION:2.0".into(),
        "PRODID:-//madOps//Bookings//EN".into(),
        "BEGIN:VEVENT".into(),
        format!("UID:{}", &sha256_hex(&event.our_id)[..32]),
        format!("DTSTAMP:{}", utc(now)),
        format!("DTSTART:{start}"),
        format!("DTEND:{end}"),
        format!("SUMMARY:{}", escape(&event.title)),
    ];
    if let Some(url) = event.video_url.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("LOCATION:{}", escape(url)));
        if url.strip_prefix("https://").is_some_and(|s| !s.is_empty() && !s.contains(is_space)) {
            lines.push(format!("URL:{url}"));
        }
    }
    lines.extend([
        "TRANSP:OPAQUE".into(),
        format!("X-BOOKING-REF:{}", escape(&event.our_id)),
        format!("X-BOOKING-AT:{start}/{end}"),
        "END:VEVENT".into(),
        "END:VCALENDAR".into(),
        String::new(),
    ]);
    Ok(lines.into_iter().map(fold).collect::<Vec<_>>().join("\r\n"))
}

struct Prop<'a> {
    zone: Option<&'a str>,
    value: &'a str,
}

type Props<'a> = HashMap<String, Vec<Prop<'a>>>;

fn instant(value: &str, tzid: Option<&str>, zone: &str) -> Option<(i64, bool)> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{4})([0-9]{2})([0-9]{2})(?:T([0-9]{2})([0-9]{2})([0-9]{2})(Z)?)?$").unwrap());
    let m = DATE.captures(trim(value))?;
    if m.get(7).is_some() {
        let n = |i: usize| m[i].parse::<i64>().unwrap_or(0);
        return Some((date_utc(n(1), n(2) - 1, n(3), n(4), n(5), n(6)), false));
    }
    let date = local_date(&format!("{}-{}-{}", &m[1], &m[2], &m[3])).ok()?;
    let tz = tzid.filter(|v| is_time_zone(v)).unwrap_or(zone);
    if m.get(4).is_none() {
        return Some((start_of_day(date.as_str(), tz), true));
    }
    let time = format!("{}:{}:{}", &m[4], &m[5], &m[6]);
    Some((try_instant_at(date.as_str(), &time, tz).ok()?, false))
}

fn duration(value: &str) -> Option<i64> {
    static PATTERN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([+-])?P(?:([0-9]+)W)?(?:([0-9]+)D)?(?:T(?:([0-9]+)H)?(?:([0-9]+)M)?(?:([0-9]+)S)?)?$").unwrap());
    let m = PATTERN.captures(trim(value))?;
    let n = |i| m.get(i).and_then(|v| v.as_str().parse::<f64>().ok()).unwrap_or(0.0);
    let ms = ((n(2) * 7.0 + n(3)) * 86_400.0 + n(4) * 3600.0 + n(5) * 60.0 + n(6)) * 1000.0;
    Some(if value.trim_start().starts_with('-') { -ms } else { ms } as i64)
}

#[derive(Clone)]
pub struct Event {
    pub instance: i64,
    pub start: i64,
    pub end: i64,
    pub summary: Option<String>,
    pub free: bool,
    pub ours: bool,
    pub moved: bool,
}

fn instances(props: &Props, zone: &str, from: i64, to: i64, out: &mut Vec<Event>) {
    static ESCAPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\([\\,;nN])").unwrap());
    let one = |key: &str| props.get(key)?.first();
    let at = |key| {
        let p = one(key)?;
        instant(p.value, p.zone, zone)
    };
    let Some((start, date)) = at("DTSTART") else { return };
    let length = at("DTEND").map(|(end, _)| end - start).or_else(|| duration(one("DURATION")?.value)).unwrap_or(if date { DAY } else { 0 });
    let end = start.saturating_add(length);
    let summary = one("SUMMARY").map(|s| {
        ESCAPED
            .replace_all(s.value, |m: &Captures| match &m[1] {
                "n" | "N" => "\n".to_owned(),
                c => c.to_owned(),
            })
            .into_owned()
    });
    let free = one("TRANSP").is_some_and(|p| trim(p.value).eq_ignore_ascii_case("transparent"))
        || one("STATUS").is_some_and(|p| trim(p.value).eq_ignore_ascii_case("cancelled"));
    if let Some(rule) = one("RRULE")
        && one("RECURRENCE-ID").is_none()
    {
        let skipped: HashSet<_> =
            props.get("EXDATE").into_iter().flatten().flat_map(|p| p.value.split(',').map(|v| instant(v, p.zone, zone).map_or(-1, |(at, _)| at))).collect();
        let all = rrule_between(rule.value, start, from.saturating_sub(length.max(0)), to).unwrap_or_else(|| vec![start]);
        for at in all.into_iter().filter(|s| !skipped.contains(s)) {
            out.push(Event { instance: at, start: at, end: at.saturating_add(length), summary: summary.clone(), free, ours: false, moved: false });
        }
        return;
    }
    if start >= to || start.saturating_add(length.max(1)) <= from {
        return;
    }
    let instance = at("RECURRENCE-ID").map_or(start, |(n, _)| n);
    let ours = one("X-BOOKING-REF").is_some();
    let mut wrote = one("X-BOOKING-AT").map_or("", |p| p.value).split('/').map(|s| instant(s, None, "UTC").map(|(at, _)| at));
    let moved = ours && (wrote.next().flatten() != Some(start) || wrote.next().flatten() != Some(end));
    out.push(Event { instance, start, end, summary, free, ours, moved });
}

pub fn events(data: &str, from: i64, to: i64) -> Vec<Event> {
    static FOLD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r?\n[ \t]").unwrap());
    let data = FOLD.replace_all(data, "");
    let mut out = Vec::new();
    let mut zone = "UTC";
    let mut props = None;
    for line in data.lines() {
        let mut quoted = false;
        let Some(colon) = line
            .char_indices()
            .rev()
            .filter_map(|(at, c)| {
                if c == '"' {
                    quoted = !quoted
                }
                (c == ':' && !quoted).then_some(at)
            })
            .last()
            .filter(|&i| i > 0)
        else {
            continue;
        };
        let mut head = line[..colon].split(';');
        let name = head.next().unwrap_or_default().to_uppercase();
        let value = &line[colon + 1..];
        if name == "BEGIN" && value.eq_ignore_ascii_case("VEVENT") {
            props = Some(Props::new());
            continue;
        }
        if name == "END"
            && value.eq_ignore_ascii_case("VEVENT")
            && let Some(current) = props.take()
        {
            instances(&current, zone, from, to, &mut out);
            continue;
        }
        if ((name == "TZID" && props.is_none()) || name == "X-WR-TIMEZONE") && is_time_zone(trim(value)) {
            zone = trim(value)
        }
        if let Some(current) = &mut props {
            let tzid = head.rev().find_map(|p| {
                let mut pair = p.split('=');
                if !pair.next()?.eq_ignore_ascii_case("TZID") {
                    return None;
                }
                Some(pair.next().unwrap_or("").trim_matches('"'))
            });
            current.entry(name).or_default().push(Prop { zone: tzid, value });
        }
    }
    out
}

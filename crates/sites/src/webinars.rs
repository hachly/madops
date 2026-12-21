// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::LazyLock;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::{iso_ms, parse_instant_ms};
use madops_base::params;
use madops_base::record::hooks::{MergeCheck, RecordMerge};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, changed, db_of, one, rows};
use madops_base::shared::wall_clock::{date_of, instant_at, is_time_zone};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::Sha256;

use crate::rrule;
use crate::store::number;

pub const WEBINAR_TOKEN: &str = "sites.webinar";
pub const REGISTRANT_KIND: &str = "sites-webinar-registrant";
pub const ROOM_KIND: &str = "sites-webinar-room";
pub const REGISTERED: &str = "sites.webinar.registered";
pub const REGISTERED_AGAIN: &str = "sites.webinar.registered-again";
pub const REMINDER_DUE: &str = "sites.webinar.reminder-due";
pub const JOIN_EARLY_MS: i64 = 10 * 60_000;
pub const WATCH_GRACE_MS: i64 = 2 * 3_600_000;
pub const REMINDERS_MS: [i64; 2] = [24 * 3_600_000, 3_600_000];
pub const DEFAULT_MINUTES: i64 = 60;

pub fn registrant_logged_as(snapshot: Value, hidden: &BTreeSet<String>) -> Value {
    match snapshot {
        Value::Object(map) if hidden.contains("email") => Value::Object(map.into_iter().filter(|(k, _)| k != "email").collect()),
        other => other,
    }
}

pub async fn registrant_merge_check(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<MergeCheck, Error> {
    let mut check = MergeCheck::default();
    if merge.kind != "contact" {
        return Ok(check);
    }
    let counted = one(
        db_of(ctx)?,
        "SELECT count(*) AS n FROM sites_webinar_registrants WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3",
        params![&place.sub_account_id, &place.account_id, &merge.merged_id],
    )
    .await?;
    check.moves.insert("registrations".into(), counted.map_or(0, |r| number(&r, "n")));
    Ok(check)
}

pub async fn follow_registrant_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    if merge.kind != "contact" {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let found = rows(
        db,
        "SELECT id, version::text AS version FROM sites_webinar_registrants WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id FOR UPDATE",
        params![&place.sub_account_id, &place.account_id, &merge.merged_id],
    )
    .await?;
    for row in found {
        let id = row.string("id");
        let version = number(&row, "version");
        let moved = one(
            db,
            "UPDATE sites_webinar_registrants SET contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, &id, &merge.kept_id],
        )
        .await?;
        let after = moved.map_or(version + 1, |m| number(&m, "version"));
        changed(ctx, REGISTRANT_KIND, &id, Some((&json!({ "contactId": merge.merged_id }), version)), (&json!({ "contactId": merge.kept_id }), after));
    }
    Ok(())
}

pub struct RegistrantTarget;

#[async_trait]
impl RecordUndoTarget for RegistrantTarget {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM sites_webinar_registrants WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        Ok(row.map(|r| number(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(contact_id) = state.get("contactId").and_then(Value::as_str) else {
            return Err(Error::other(format!("a webinar registrant's line names no Contact to put back ({record_id})")));
        };
        let row = one(
            db,
            "UPDATE sites_webinar_registrants SET contact_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, record_id, contact_id],
        )
        .await?;
        let Some(row) = row else { return Err(Error::other(format!("webinar registrant {record_id} is gone"))) };
        Ok(Restored { version: number(&row, "version"), ..Restored::default() })
    }
}

pub fn sessions_of(settings: &Value) -> Vec<Value> {
    settings.get("webinar").and_then(|w| w.get("sessions")).and_then(Value::as_array).cloned().unwrap_or_default()
}

pub fn session_out(session: &Value) -> Value {
    let field = |key: &str| session.get(key).cloned();
    let mut out = Map::new();
    for key in ["id", "startsAt", "recurrence", "mode", "recordingVideoId", "durationMinutes"] {
        if let Some(value) = field(key) {
            out.insert(key.to_owned(), value);
        }
    }
    Value::Object(out)
}

static LOCAL_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([01]\d|2[0-3]):[0-5]\d$").unwrap_or_else(|_| unreachable!()));
static RRULE_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^RRULE:").unwrap_or_else(|_| unreachable!()));
static HAS_FREQ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|;)FREQ=").unwrap_or_else(|_| unreachable!()));
static HAS_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|;)(BYHOUR|BYMINUTE|BYSECOND)=").unwrap_or_else(|_| unreachable!()));

fn rule_text(rule: &str) -> String {
    RRULE_PREFIX.replace(madops_base::shared::js::trim(rule), "").into_owned()
}

pub fn rule_problem(rule: &str) -> Option<String> {
    let text = rule_text(rule);
    if !HAS_FREQ.is_match(&text) {
        return Some("A repeating rule names how often, such as FREQ=WEEKLY;BYDAY=TU.".into());
    }
    if HAS_TIME.is_match(&text) {
        return Some("The rule repeats days; the session's time of day is its own startsAt, such as 18:00.".into());
    }
    match rrule::parse(&text) {
        Ok(_) => None,
        Err(message) => Some(format!("The rule cannot be read: {message}.")),
    }
}

pub fn local_time_problem(time: &str) -> Option<String> {
    if LOCAL_TIME.is_match(time) { None } else { Some("A local time of day, such as 18:00.".into()) }
}

pub fn time_zone_problem(zone: &str) -> Option<String> {
    if is_time_zone(zone) { None } else { Some("A named IANA time zone, such as Europe/Paris.".into()) }
}

fn floating(date: &str) -> i64 {
    let mut parts = date.split('-').map(|p| p.parse::<i64>().unwrap_or(0));
    let (y, m, d) = (parts.next().unwrap_or(0), parts.next().unwrap_or(1), parts.next().unwrap_or(1));
    parse_instant_ms(&format!("{y:04}-{m:02}-{d:02}T00:00:00.000Z")).unwrap_or(0)
}

struct Recurrence {
    rule: String,
    time_zone: String,
    starts_at: String,
}

fn recurrence_of(session: &Value) -> Option<Recurrence> {
    let r = session.get("recurrence").filter(|r| r.is_object())?;
    let text = |key: &str| r.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    Some(Recurrence { rule: text("rule"), time_zone: text("timeZone"), starts_at: text("startsAt") })
}

fn starts_at(session: &Value) -> Option<&str> {
    session.get("startsAt").and_then(Value::as_str)
}

pub fn is_occurrence(session: &Value, at: i64) -> bool {
    if let Some(starts) = starts_at(session) {
        return madops_base::js::date_parse(starts) == Some(at);
    }
    let Some(recurrence) = recurrence_of(session) else { return false };
    let day = date_of(at, &recurrence.time_zone).into_string();
    if instant_at(&day, &recurrence.starts_at, &recurrence.time_zone) != at {
        return false;
    }
    let since = session.get("since").and_then(Value::as_str).map_or_else(|| day.clone(), str::to_owned);
    if day < since {
        return false;
    }
    let Ok(rule) = rrule::parse(&rule_text(&recurrence.rule)) else { return false };
    let midnight = floating(&day);
    !rrule::between(&rule, floating(&since), midnight - 1, midnight + 1, true).is_empty()
}

pub fn next_occurrence(session: &Value, from: i64) -> Option<i64> {
    if let Some(starts) = starts_at(session) {
        let at = madops_base::js::date_parse(starts)?;
        return (at >= from).then_some(at);
    }
    let recurrence = recurrence_of(session)?;
    let since = session.get("since").and_then(Value::as_str).map_or_else(|| date_of(from, &recurrence.time_zone).into_string(), str::to_owned);
    let rule = rrule::parse(&rule_text(&recurrence.rule)).ok()?;
    let dtstart = floating(&since);
    let mut cursor = floating(&date_of(from, &recurrence.time_zone));
    for guard in 0..400 {
        let next = rrule::after(&rule, dtstart, cursor, guard == 0)?;
        let date = iso_ms(next);
        let at = instant_at(&date[..10], &recurrence.starts_at, &recurrence.time_zone);
        if at >= from {
            return Some(at);
        }
        cursor = next;
    }
    None
}

pub fn today_in(zone: &str, now: i64) -> String {
    date_of(now, zone).into_string()
}

fn hmac(key: &[u8], text: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
    mac.update(text);
    mac.finalize().into_bytes().to_vec()
}

pub fn watch_token(key: &[u8], project_id: &str, registrant_id: &str) -> String {
    let inner = hmac(key, b"sites.webinar.watch");
    let mac = URL_SAFE_NO_PAD.encode(hmac(&inner, registrant_id.as_bytes()));
    format!("{}{mac}", project_id.replace('-', ""))
}

static WATCH_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9a-f]{32})[A-Za-z0-9_-]{43}$").unwrap_or_else(|_| unreachable!()));

pub fn webinar_of_token(token: &str) -> Option<String> {
    let hex = WATCH_TOKEN.captures(token)?.get(1)?.as_str();
    Some(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

pub fn room_name(project_id: &str, session_id: &str, starts_at: i64) -> String {
    format!("webinar-{project_id}-{session_id}-{starts_at}")
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use madops_base::Platform;
use madops_base::context::BusinessEventInput;
use madops_base::db::{Database, Db, Param, Row, TxOptions};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::record::country::{place_zone, user_time_zones};
use madops_base::record::{Place as RecordPlace, derived_id, json_object};
use madops_base::seams::calendar_providers::{Again, BookedMeeting, MeetingBooking, MovedMeeting, Notice, OurEvent, OutsideError, OutsideEvent, OutsideKind, OutsideMethod, OutsideProvider, OutsideProviders, Pushed, CopyChange, broken_calendar_words, outside_provider_title};
use madops_base::seams::Seams;
use madops_base::seams::declared::brands::require_brands;
use madops_base::seams::networks::{SignIn, SignInOptions, TroubleKind, create_sign_in};
use madops_base::seams::relay::{RelayError, refusal_passes, refusal_stands};
use madops_base::shared::js::trim;
use madops_base::shared::wall_clock::{is_time_zone, local_date, start_of_day, try_instant_at};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::ActionClass;
use serde_json::{Map, Value, json};

use crate::availability::{OccurrenceRead, OccurrenceSource, SeriesException, SeriesRule, hours_of, occurrences_between, occurrences_read};
use crate::store::kinds;
use crate::time::{day_words, local_of};
use crate::tools::confirmations::{link_made, resume_confirmations};
use crate::tools::elsewhere::sha256_hex;

pub const PARKED: &str = "infinity";
pub const CALENDAR_CALLBACK_PATH: &str = "/calendars/callback";

const HORIZON_DAYS: i64 = 1_600;
const DAY: i64 = 86_400_000;
const WRITES_PER_SECOND: usize = 10;
const WRITE_WINDOW: Duration = Duration::from_millis(1_000);
const ROUND_GAP_SECONDS: i64 = 1;
const CLAIM_SECONDS: i64 = 300;

pub fn unpark_when(changed: &str) -> String {
    format!("sync_claimed_until = CASE WHEN {changed} AND sync_claimed_until = '{PARKED}'::timestamptz THEN NULL ELSE sync_claimed_until END")
}

pub async fn unpark(db: &Db, sub_account_id: &str, user_id: &str) -> Result<(), Error> {
    db.execute(
        &format!("UPDATE bookings SET sync_claimed_until = NULL WHERE sub_account_id = $1 AND user_ids[1] = $2::uuid AND synced_at IS NULL AND sync_claimed_until = '{PARKED}'::timestamptz"),
        &[Param::from(sub_account_id), Param::from(user_id)],
    )
    .await?;
    Ok(())
}

pub async fn unpark_uncopied(db: &Db, sub_account_id: &str, user_id: &str) -> Result<(), Error> {
    db.execute(
        &format!(
            "UPDATE bookings SET sync_claimed_until = NULL
      WHERE sub_account_id = $1 AND user_ids[1] = $2::uuid AND synced_at IS NULL AND sync_claimed_until = '{PARKED}'::timestamptz
        AND outside_event_id IS NULL AND outside_event_ids = '{{}}'::jsonb"
        ),
        &[Param::from(sub_account_id), Param::from(user_id)],
    )
    .await?;
    Ok(())
}

fn parsed(text: Option<&str>) -> Option<i64> {
    text.and_then(date_parse)
}

fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn list_at<'a>(v: &'a Value, key: &str) -> Vec<&'a Value> {
    v.get(key).and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default()
}

fn number_text(n: Option<i64>) -> String {
    n.map_or_else(|| "NaN".to_owned(), |n| n.to_string())
}

pub fn freed_busy(data: &Value, since: i64, now: &[Value]) -> Option<(i64, i64)> {
    let blocking: HashSet<&str> = list_at(data, "calendars").into_iter().filter(|c| c.get("blocks") == Some(&Value::Bool(true))).filter_map(|c| str_at(c, "id")).collect();
    let key = |e: &Value| format!("{} {} {} {}", str_at(e, "id").unwrap_or(""), str_at(e, "calendarId").unwrap_or(""), number_text(parsed(str_at(e, "start"))), number_text(parsed(str_at(e, "end"))));
    let stays: HashSet<String> = now.iter().map(key).collect();
    let freed: Vec<&Value> = list_at(data, "busy")
        .into_iter()
        .filter(|e| blocking.contains(str_at(e, "calendarId").unwrap_or("")) && parsed(str_at(e, "end")).is_some_and(|end| end > since) && !stays.contains(&key(e)))
        .collect();
    if freed.is_empty() {
        return None;
    }
    let from = freed.iter().filter_map(|e| parsed(str_at(e, "start"))).min()?;
    let to = freed.iter().filter_map(|e| parsed(str_at(e, "end"))).max()?;
    Some((from, to))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Failure {
    Later,
    Broken,
    Skipped,
    Unknown,
}

fn kind_of(error: &OutsideError) -> Option<String> {
    match error {
        OutsideError::Trouble(t) | OutsideError::WriteRefused(t) => Some(t.kind.as_str().to_owned()),
        OutsideError::Relay(RelayError::Failed(f)) => f.kind.clone(),
        _ => None,
    }
}

fn name_of(error: &OutsideError) -> Option<String> {
    match error {
        OutsideError::Unreached(_) => Some("Unreached".to_owned()),
        OutsideError::WriteRefused(_) => Some("CalendarWriteRefused".to_owned()),
        OutsideError::Relay(RelayError::Failed(f)) => Some(f.name.clone()),
        _ => None,
    }
}

fn relay_waits(error: &OutsideError) -> bool {
    match error {
        OutsideError::Relay(relay) => relay.is_uncertain() || (relay.is_refusal() && refusal_passes(relay)),
        _ => false,
    }
}

fn stands(error: &OutsideError) -> bool {
    matches!(error, OutsideError::Relay(relay) if refusal_stands(relay))
}

fn passing(error: &OutsideError) -> bool {
    let kind = kind_of(error);
    name_of(error).as_deref() == Some("Unreached") || matches!(kind.as_deref(), Some("throttled" | "unavailable")) || relay_waits(error)
}

fn sign_in_refused(error: &OutsideError) -> bool {
    kind_of(error).as_deref() == Some(TroubleKind::Revoked.as_str())
}

pub fn failure_of(error: &OutsideError) -> Failure {
    if passing(error) {
        return Failure::Later;
    }
    let kind = kind_of(error);
    if sign_in_refused(error) || stands(error) {
        return Failure::Broken;
    }
    match kind.as_deref() {
        Some("refused" | "gone") => Failure::Skipped,
        _ => Failure::Unknown,
    }
}

fn retry_after_of(error: &OutsideError) -> i64 {
    match error {
        OutsideError::Trouble(t) | OutsideError::WriteRefused(t) => t.retry_after_seconds.filter(|s| *s > 0).unwrap_or(0),
        OutsideError::Relay(RelayError::Failed(f)) => f.retry_after_seconds.filter(|s| s.is_finite() && *s > 0.0).map_or(0, |s| s.ceil() as i64),
        _ => 0,
    }
}

fn write_refused(error: &OutsideError) -> bool {
    name_of(error).as_deref() == Some("CalendarWriteRefused")
}

fn on_error(error: &dyn std::fmt::Display) {
    madops_base::front::log::report_error("calendars.sync", &error.to_string());
}

pub fn acting_for(provider: &Arc<dyn OutsideProvider>, sub_account_id: &str) -> Arc<dyn OutsideProvider> {
    provider.for_sub_account(sub_account_id).unwrap_or_else(|| provider.clone())
}

pub fn providers_of(seams: &Seams) -> OutsideProviders {
    madops_base::seams::calendar_providers::outside_providers_listed(seams).into_iter().collect()
}

pub struct CalendarPlatform {
    platform: Platform,
    sign_in: OnceLock<Arc<dyn SignIn>>,
}

pub fn put_platform(platform: &Platform) {
    platform.seams.put::<CalendarPlatform>(Arc::new(CalendarPlatform { platform: platform.clone(), sign_in: OnceLock::new() }));
}

pub fn sign_in(seams: &Seams) -> Result<Arc<dyn SignIn>, Error> {
    let held = seams.find::<CalendarPlatform>().ok_or_else(|| Error::other("The calendars module is not set up on this server."))?;
    if let Some(made) = held.sign_in.get() {
        return Ok(made.clone());
    }
    let platform = &held.platform;
    let confirmation = require_brands(seams)?.sign_in_confirmation();
    let made = create_sign_in(
        seams,
        SignInOptions {
            key: platform.key("calendar-sign-in")?.to_vec(),
            hook_base: platform.settings()?.hook_base.clone(),
            clock: platform.clock.clone(),
            purpose: Some("calendar".to_owned()),
            path: Some(CALENDAR_CALLBACK_PATH.to_owned()),
            result_key: None,
            confirmation: Some(confirmation),
        },
    )?;
    Ok(held.sign_in.get_or_init(|| made).clone())
}

fn host_of_url(url: &str) -> String {
    url.split_once("://").map_or("", |(_, rest)| rest).split(['/', '?', '#']).next().unwrap_or("").to_lowercase()
}

pub fn callback_routes(platform: &Platform) -> axum::Router {
    let hosts = platform.clone();
    let host: madops_base::front::routes::HostTest = Arc::new(move |host: &str| hosts.settings().is_ok_and(|s| host_of_url(&s.hook_base) == host));
    let seams = platform.seams.clone();
    madops_base::front::routes::routes(platform)
        .on(axum::http::Method::GET, &format!("{CALENDAR_CALLBACK_PATH}/:network"), Some(host), move |incoming: madops_base::front::Incoming| {
            let seams = seams.clone();
            async move {
                let signing = match sign_in(&seams) {
                    Ok(signing) => signing,
                    Err(error) => return madops_base::front::reply::text(500, &error.to_string()),
                };
                let mut request = axum::http::Request::builder().method(incoming.method.clone()).uri(incoming.url.as_str());
                for (name, value) in &incoming.headers {
                    request = request.header(name, value);
                }
                match request.body(axum::body::Body::from(incoming.body.clone().unwrap_or_default())) {
                    Ok(request) => signing.callback(request).await,
                    Err(error) => madops_base::front::reply::text(400, &error.to_string()),
                }
            }
        })
        .done()
}

async fn sys(database: &Database, sql: String, params: Vec<Param>) -> Result<Vec<Row>, Error> {
    database.system(|db| async move { Ok(db.query(&sql, &params).await?) }).await
}

async fn sys_count(database: &Database, sql: String, params: Vec<Param>) -> Result<u64, Error> {
    database.system(|db| async move { Ok(db.execute(&sql, &params).await?) }).await
}

const LINK_FROM: &str = "b.location->>'kind' = 'video' AND b.location->>'videoUrl' IS NULL AND b.status <> 'cancelled'
       AND c.sub_account_id = b.sub_account_id AND c.account_id = b.account_id AND c.kind = 'calendar-connection' AND c.deleted_at IS NULL AND c.data->>'kind' = 'video'
       AND c.data->>'userId' = b.user_ids[1]::text AND coalesce(b.location->>'provider', c.data->>'provider') = c.data->>'provider'";

pub async fn link_coming(db: &Db, place: &RecordPlace, booking_id: &str) -> Result<bool, Error> {
    let found = db
        .query(
            &format!(
                "SELECT 1 FROM bookings b, calendar_objects c WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.id = $3 AND {LINK_FROM}
       AND b.synced_at IS NULL AND c.data->>'status' = 'connected' AND b.outside_event_at->>('meeting:' || c.id) IS DISTINCT FROM 'failed' LIMIT 1 FOR SHARE OF b"
            ),
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(booking_id)],
        )
        .await?;
    Ok(!found.is_empty())
}

pub async fn without_link(db: &Db, place: &RecordPlace, user_id: &str, now: i64) -> Result<HashMap<String, Vec<Value>>, Error> {
    let found = db
        .query(
            &format!(
                "SELECT c.id AS connection, b.id, cal.data->>'name' AS calendar, b.start_at FROM bookings b JOIN calendar_objects cal ON cal.sub_account_id = b.sub_account_id AND cal.id = b.calendar_id, calendar_objects c
       WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.user_ids[1] = $3::uuid AND {LINK_FROM} AND coalesce(b.series_end_at, b.end_at) > $4::timestamptz
         AND (c.data->>'status' = 'broken' OR b.outside_event_at->>('meeting:' || c.id) = 'failed')
         AND NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = b.sub_account_id AND r.account_id = b.account_id AND r.kind = 'booking' AND r.id = b.id AND r.deleted_at IS NOT NULL)
       ORDER BY b.start_at, b.id LIMIT 100"
            ),
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(user_id), Param::from(iso_ms(now))],
        )
        .await?;
    let mut out: HashMap<String, Vec<Value>> = HashMap::new();
    for row in &found {
        out.entry(row.string("connection")).or_default().push(json!({ "bookingId": row.string("id"), "calendar": row.str("calendar").unwrap_or_default(), "start": iso_ms(row.ms("start_at").unwrap_or(0)) }));
    }
    Ok(out)
}

async fn stop_waiting(database: &Database, booking: Option<&(TenantContext, RecordPlace, String)>, made: bool) -> Result<(), Error> {
    let Some((tenant, place, id)) = booking.cloned() else { return Ok(()) };
    database
        .with_tenant(&tenant, &TxOptions::default(), |db| async move {
            if made {
                link_made(&db, &place, &id).await?;
            }
            resume_confirmations(&db, &place, &[id]).await
        })
        .await
}

#[derive(Clone)]
struct Conn {
    sub_account_id: String,
    account_id: String,
    id: String,
    data: Value,
}

impl Conn {
    fn of(row: &Row) -> Self {
        Conn { sub_account_id: row.string("sub_account_id"), account_id: row.string("account_id"), id: row.string("id"), data: row.value("data") }
    }
    fn get(&self, key: &str) -> &str {
        str_at(&self.data, key).unwrap_or("")
    }
    fn user_id(&self) -> &str {
        self.get("userId")
    }
    fn provider(&self) -> &str {
        self.get("provider")
    }
    fn account(&self) -> &str {
        self.get("account")
    }
    fn is_calendar(&self) -> bool {
        self.get("kind") == "calendar"
    }
    fn is_video(&self) -> bool {
        self.get("kind") == "video"
    }
    fn calendars(&self) -> Vec<&Value> {
        list_at(&self.data, "calendars")
    }
    fn receiving(&self) -> Option<String> {
        self.calendars().into_iter().find(|c| c.get("receivesBookings") == Some(&Value::Bool(true))).and_then(|c| str_at(c, "id").map(str::to_owned))
    }
}

async fn mark_broken(database: &Database, conn: &Conn, sign_in_refused: bool) -> Result<(), Error> {
    let place = RecordPlace::new(conn.sub_account_id.clone(), conn.account_id.clone());
    let (id, user) = (conn.id.clone(), conn.user_id().to_owned());
    let told = sign_in_refused && conn.is_calendar();
    let title = format!("{} needs to reconnect", outside_provider_title(conn.provider()));
    let connection = conn.data.clone();
    database
        .system(|db| async move {
            let marked = db
                .execute(
                    r#"UPDATE calendar_objects SET data = data || '{"status": "broken"}'::jsonb, version = version + 1 WHERE sub_account_id = $1 AND id = $2 AND data->>'status' = 'connected'"#,
                    &[Param::from(place.sub_account_id.as_str()), Param::from(id.as_str())],
                )
                .await?;
            if marked == 0 || !told {
                return Ok(());
            }
            let zone = match user_time_zones(&db, &place.account_id, std::slice::from_ref(&user)).await?.remove(&user) {
                Some(zone) => zone,
                None => place_zone(&db, &place).await?,
            };
            let body = broken_calendar_words(&connection, &zone);
            let data = json!({ "connectionId": id, "notify": { "userIds": [user], "title": title, "body": body, "recordId": id, "recordKind": "calendar-connection" } });
            let tenant = TenantContext::new(place.account_id, Some(place.sub_account_id), Principal::new(PrincipalKind::System, "calendars.sync"), 1);
            let action = ActionInput {
                action: "calendars.connection.broken".into(),
                action_class: Some(ActionClass::Irreversible),
                events: vec![BusinessEventInput::new("calendars.connection.broken", json_object(&data))],
                reason: Some(title),
                ..ActionInput::default()
            };
            append_action(&db, &tenant, &action, &AppendOptions::default()).await?;
            Ok(())
        })
        .await
}

#[derive(Clone, PartialEq)]
struct CopyHome {
    connection: String,
    calendar: String,
}

impl CopyHome {
    fn of(v: &Value) -> Option<Self> {
        Some(CopyHome { connection: str_at(v, "connection")?.to_owned(), calendar: str_at(v, "calendar")?.to_owned() })
    }
    fn to_json(&self) -> Value {
        json!({ "connection": self.connection, "calendar": self.calendar })
    }
}

struct BookingAt {
    id: String,
    status: String,
    start_at: i64,
    end_at: i64,
    time_zone: String,
    recurrence: Option<SeriesRule>,
    exceptions: Vec<SeriesException>,
    user_ids: Vec<String>,
    synced_at: Option<i64>,
    name: Option<String>,
    outside_event_id: Option<String>,
    outside_event_ids: Map<String, Value>,
    outside_event_at: Map<String, Value>,
    outside_calendar: Option<CopyHome>,
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn object(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

impl BookingAt {
    fn of(row: &Row) -> Self {
        BookingAt {
            id: row.string("id"),
            status: row.string("status"),
            start_at: row.ms("start_at").unwrap_or(0),
            end_at: row.ms("end_at").unwrap_or(0),
            time_zone: row.string("time_zone"),
            recurrence: SeriesRule::from_value(&row.value("recurrence")),
            exceptions: SeriesException::list(&row.value("exceptions")),
            user_ids: strings(&row.value("user_ids")),
            synced_at: row.ms("synced_at"),
            name: row.str("name"),
            outside_event_id: row.str("outside_event_id"),
            outside_event_ids: object(row.value("outside_event_ids")),
            outside_event_at: object(row.value("outside_event_at")),
            outside_calendar: CopyHome::of(&row.value("outside_calendar")),
        }
    }
    fn source(&self) -> OccurrenceSource<'_> {
        OccurrenceSource { start_at: self.start_at, end_at: self.end_at, recurrence: self.recurrence.as_ref(), exceptions: &self.exceptions, status: &self.status, reschedules: None }
    }
}

async fn users_bookings(db: &Db, sub_account_id: &str, user_id: &str) -> Result<Vec<BookingAt>, Error> {
    let found = db.query(
        "SELECT b.id, b.calendar_id, b.status, b.start_at, b.end_at, b.time_zone, b.recurrence, b.exceptions, b.user_ids, b.synced_at,
       b.outside_event_id, b.outside_event_ids, b.outside_event_at, b.outside_calendar, c.data->>'name' AS name
     FROM bookings b JOIN calendar_objects c ON c.sub_account_id = b.sub_account_id AND c.id = b.calendar_id
     WHERE b.sub_account_id = $1 AND $2 = ANY (b.user_ids) AND b.status <> 'cancelled' AND coalesce(b.series_end_at, b.end_at) > now() - interval '1 day'
       AND NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = b.sub_account_id AND r.account_id = b.account_id AND r.kind = 'booking' AND r.id = b.id AND r.deleted_at IS NOT NULL)
     ORDER BY b.start_at, b.id",
        &[Param::from(sub_account_id), Param::from(user_id)],
    )
    .await?;
    Ok(found.iter().map(BookingAt::of).collect())
}

fn window_of(now: i64) -> (i64, i64) {
    (now - DAY, now + HORIZON_DAYS * DAY)
}

#[derive(Clone)]
struct Live {
    original_date: Option<String>,
    start: i64,
    end: i64,
    event_id: Option<String>,
}

fn id_at(map: &Map<String, Value>, date: &str) -> Option<String> {
    map.get(date).and_then(Value::as_str).map(str::to_owned)
}

fn live_occurrences(b: &BookingAt, now: i64) -> Result<Vec<Live>, Error> {
    if b.recurrence.is_none() {
        return Ok(vec![Live { original_date: None, start: b.start_at, end: b.end_at, event_id: b.outside_event_id.clone() }]);
    }
    let (from, to) = window_of(now);
    Ok(occurrences_between(&b.source(), from, to)?
        .into_iter()
        .filter(|o| !o.cancelled && o.original_date.is_some())
        .map(|o| {
            let event_id = o.original_date.as_deref().and_then(|d| id_at(&b.outside_event_ids, d));
            Live { original_date: o.original_date, start: o.start, end: o.end, event_id }
        })
        .collect())
}

fn receiving_of(conns: &[Conn], providers: Option<&OutsideProviders>) -> Option<(usize, String)> {
    for (i, conn) in conns.iter().enumerate() {
        if !conn.is_calendar() || providers.is_some_and(|p| p.get(conn.provider()).is_none_or(|p| !p.offers(OutsideMethod::Push))) {
            continue;
        }
        if let Some(calendar) = conn.receiving() {
            return Some((i, calendar));
        }
    }
    None
}

async fn zone_of(db: &Db, place: &RecordPlace, user_id: &str) -> Result<String, Error> {
    let user = [user_id.to_owned()];
    let hours = hours_of(db, place, &user, &[]).await?.users.remove(user_id);
    if let Some(zone) = hours.map(|h| h.time_zone).filter(|zone| is_time_zone(zone)) {
        return Ok(zone);
    }
    match user_time_zones(db, &place.account_id, &user).await?.remove(user_id) {
        Some(zone) => Ok(zone),
        None => place_zone(db, place).await,
    }
}

fn moment(text: String, zone: &str) -> String {
    let (day, time) = text.split_once('T').unwrap_or((&text, ""));
    let Ok(day) = local_date(day) else { return text };
    let at = if time.is_empty() { Ok(start_of_day(&day, zone)) } else { try_instant_at(&day, time, zone) };
    at.map_or(text, iso_ms)
}

struct CopyChanged<'a> {
    booking: &'a BookingAt,
    occurrence: Live,
    event: OutsideEvent,
    moved: bool,
}

fn copies_changed<'a>(conn: &Conn, rows: &'a [BookingAt], read: &[OutsideEvent], now: i64) -> Result<Vec<CopyChanged<'a>>, Error> {
    let copies: Vec<&OutsideEvent> = read.iter().filter(|e| e.copy.is_some()).collect();
    if copies.is_empty() {
        return Ok(Vec::new());
    }
    let receiving = receiving_of(std::slice::from_ref(conn), None);
    let mut out = Vec::new();
    for b in rows {
        let home = match &b.outside_calendar {
            Some(home) => Some(home.clone()),
            None => match &receiving {
                Some((_, calendar)) if b.user_ids.first().map(String::as_str) == Some(conn.user_id()) => Some(CopyHome { connection: conn.id.clone(), calendar: calendar.clone() }),
                _ => None,
            },
        };
        let Some(home) = home.filter(|h| h.connection == conn.id) else { continue };
        for o in live_occurrences(b, now)? {
            let Some(event) = o.event_id.as_ref().and_then(|id| copies.iter().find(|e| e.id == *id && e.calendar_id == home.calendar)) else { continue };
            if event.copy == Some(CopyChange::Deleted) {
                if b.synced_at.is_some() {
                    out.push(CopyChanged { booking: b, occurrence: o.clone(), event: (*event).clone(), moved: false });
                }
            } else if parsed(Some(&event.start)) != Some(o.start) || parsed(Some(&event.end)) != Some(o.end) {
                out.push(CopyChanged { booking: b, occurrence: o.clone(), event: (*event).clone(), moved: true });
            }
        }
    }
    Ok(out)
}

fn calendar_words(provider: &str) -> &'static str {
    match provider {
        "google" => "Google",
        "outlook" => "Outlook",
        "icloud" => "iCloud",
        _ => "outside calendar",
    }
}

fn times_of(start: i64, end: i64) -> String {
    format!("{}/{}", iso_ms(start), iso_ms(end))
}

fn at_words(start: i64, zone: &str, single: bool) -> String {
    let time = local_of(start, zone).time;
    if single { format!("at {time}") } else { format!("on {} at {time}", day_words(start, zone, true)) }
}

pub fn clash_id(clash: &Value) -> String {
    derived_id(&["calendar-clash"].into_iter().chain(["bookingId", "occurrenceDate", "outsideEventId", "kind", "at"].map(|key| str_at(clash, key).unwrap_or(""))).collect::<Vec<_>>())
}

pub async fn clashes_now(db: &Db, place: &RecordPlace, user_id: &str, now: i64) -> Result<Vec<Value>, Error> {
    let conns = db
        .query(
            &format!("SELECT sub_account_id, account_id, id, data FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND {SYNC_CONNECTION} AND data->>'kind' = 'calendar' AND data->>'userId' = $3 ORDER BY created_at, id"),
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(user_id)],
        )
        .await?;
    if conns.is_empty() {
        return Ok(Vec::new());
    }
    let bookings = users_bookings(db, &place.sub_account_id, user_id).await?;
    let mut out = Vec::new();
    for conn in conns.iter().map(Conn::of) {
        clashes_with(&conn, &bookings, now, &mut out)?;
    }
    Ok(out)
}

fn clashes_with(conn: &Conn, bookings: &[BookingAt], now: i64, out: &mut Vec<Value>) -> Result<(), Error> {
    let blocking: HashSet<&str> = conn.calendars().into_iter().filter(|c| c.get("blocks") == Some(&Value::Bool(true))).filter_map(|c| str_at(c, "id")).collect();
    let busy: Vec<(i64, i64, &Value)> = list_at(&conn.data, "busy")
        .into_iter()
        .filter(|e| str_at(e, "bookingId").is_none() && blocking.contains(str_at(e, "calendarId").unwrap_or("")))
        .filter_map(|e| Some((parsed(str_at(e, "start"))?, parsed(str_at(e, "end"))?, e)))
        .collect();
    let changed = list_at(&conn.data, "changed");
    let calendar = calendar_words(conn.provider());
    for b in bookings {
        let changed: Vec<&&Value> = changed.iter().filter(|c| str_at(c, "bookingId") == Some(b.id.as_str())).collect();
        for o in live_occurrences(b, now)?.into_iter().filter(|o| o.end > now) {
            let at = at_words(o.start, &b.time_zone, o.original_date.is_none());
            let clash = |event_id: &str, at: String, message: String| json!({ "userId": conn.user_id(), "bookingId": b.id, "occurrenceDate": o.original_date, "outsideEventId": event_id, "at": at, "message": message, "status": "open", "fix": null });
            for (start, end, e) in busy.iter().filter(|(start, end, _)| *start < o.end && *end > o.start) {
                let event_id = str_at(e, "id").unwrap_or("");
                if o.event_id.as_deref() == Some(event_id) {
                    continue;
                }
                let message = format!("{} {at} clashes with {}.", b.name.as_deref().unwrap_or("An appointment"), str_at(e, "title").unwrap_or("a busy event in the outside calendar"));
                out.push(clash(event_id, format!("{} {}", times_of(o.start, o.end), times_of(*start, *end)), message));
            }
            let Some(c) = changed.iter().find(|c| str_at(c, "occurrenceDate") == o.original_date.as_deref() && str_at(c, "was") == Some(times_of(o.start, o.end).as_str())) else { continue };
            let event_id = str_at(c, "id").unwrap_or("");
            let mut found;
            if let (Some(start), Some(end)) = (parsed(str_at(c, "start")), parsed(str_at(c, "end"))) {
                let message = format!("{} {at}: its copy in the outside calendar was moved to {} at {}.", b.name.as_deref().unwrap_or("An appointment"), day_words(start, &b.time_zone, true), local_of(start, &b.time_zone).time);
                found = clash(event_id, times_of(start, end), message);
                found["kind"] = json!("moved");
            } else {
                let when = if o.original_date.is_none() { format!("on {} {at}", day_words(o.start, &b.time_zone, true)) } else { at.clone() };
                let message = format!("Your {calendar} event for {} {when} was deleted; the appointment still stands.", b.name.as_deref().unwrap_or("an appointment"));
                found = clash(event_id, times_of(o.start, o.end), message);
                found["kind"] = json!("deleted");
                found["calendar"] = json!(calendar);
                found["when"] = json!(when);
            }
            out.push(found);
        }
    }
    Ok(())
}

async fn series_come_into_window(database: &Database, conn: &Conn, rows: &[BookingAt], now: i64) -> Result<(), Error> {
    if !conn.is_calendar() || conn.receiving().is_none() {
        return Ok(());
    }
    let mut due: Vec<String> = Vec::new();
    for b in rows {
        if b.recurrence.is_none() || b.user_ids.first().map(String::as_str) != Some(conn.user_id()) || b.synced_at.is_none() {
            continue;
        }
        if live_occurrences(b, now)?.iter().any(|o| o.event_id.is_none() && !b.outside_event_at.contains_key(o.original_date.as_deref().unwrap_or(""))) {
            due.push(b.id.clone());
        }
    }
    if due.is_empty() {
        return Ok(());
    }
    sys_count(
        database,
        "UPDATE bookings SET synced_at = NULL, sync_attempts = 0 WHERE sub_account_id = $1 AND id = ANY ($2::uuid[]) AND synced_at IS NOT NULL".to_owned(),
        vec![Param::from(conn.sub_account_id.as_str()), Param::array(&due)],
    )
    .await?;
    Ok(())
}

pub async fn sync_account(platform: &Platform, name: &str, provider: &Arc<dyn OutsideProvider>, account: &str, revoked: bool) -> Result<(), Error> {
    let database = &platform.database;
    let found = sys(
        database,
        format!(
            "SELECT sub_account_id, account_id, id, data, tenancy.sub_account_live(account_id, sub_account_id) AND {OWNER_WORKS_HERE} AS live FROM calendar_objects
     WHERE kind = $1 AND deleted_at IS NULL AND data->>'provider' = $2 AND data->>'account' = $3 AND data->>'status' <> 'disconnected'"
        ),
        vec![Param::from(kinds::CONNECTION), Param::from(name), Param::from(account)],
    )
    .await?;
    for row in &found {
        let conn = Conn::of(row);
        let live = row.bool("live") == Some(true);
        if !live && !revoked {
            continue;
        }
        if revoked {
            mark_broken(database, &conn, true).await?;
            continue;
        }
        let asked = acting_for(provider, &conn.sub_account_id);
        if !conn.is_calendar() || !asked.offers(OutsideMethod::Busy) {
            continue;
        }
        let now = platform.now();
        let ids: Vec<String> = conn.calendars().into_iter().filter_map(|c| str_at(c, "id").map(str::to_owned)).collect();
        let read = match asked.busy(conn.account(), &ids, &iso_ms(now - DAY), &iso_ms(now + HORIZON_DAYS * DAY)).await {
            None => continue,
            Some(Ok(read)) => read,
            Some(Err(error)) => {
                let failure = failure_of(&error);
                if failure == Failure::Broken {
                    mark_broken(database, &conn, sign_in_refused(&error)).await?;
                } else if failure != Failure::Later {
                    on_error(&error);
                }
                continue;
            }
        };
        let now = platform.now();
        let (place, user) = (RecordPlace::new(conn.sub_account_id.clone(), conn.account_id.clone()), conn.user_id().to_owned());
        let (rows, zone) = database
            .system(|db| async move { Ok((users_bookings(&db, &place.sub_account_id, &user).await?, zone_of(&db, &place, &user).await?)) })
            .await?;
        let read: Vec<OutsideEvent> = read.into_iter().map(|e| OutsideEvent { start: moment(e.start, &zone), end: moment(e.end, &zone), ..e }).collect();
        let changed = copies_changed(&conn, &rows, &read, now)?;
        let mut busy: Vec<Value> = read.iter().filter(|e| e.copy.is_none()).map(|e| {
            let title = e.title.as_ref().and_then(Option::as_deref).map(trim).filter(|t| !t.is_empty());
            json!({ "id": e.id, "calendarId": e.calendar_id, "start": e.start, "end": e.end, "title": title })
        }).collect();
        busy.extend(changed.iter().filter(|c| c.moved).map(|c| json!({ "id": c.event.id, "calendarId": c.event.calendar_id, "start": c.event.start, "end": c.event.end, "bookingId": c.booking.id })));
        let changed: Vec<Value> = changed.iter().map(|c| {
            let (o, to) = (&c.occurrence, Some(&c.event).filter(|_| c.moved));
            json!({ "bookingId": c.booking.id, "occurrenceDate": o.original_date, "was": times_of(o.start, o.end), "id": c.event.id, "start": to.map(|e| &e.start), "end": to.map(|e| &e.end) })
        }).collect();
        let saved = sys_count(
            database,
            "UPDATE calendar_objects SET data = data || jsonb_build_object('busy', $3::jsonb, 'changed', $5::jsonb, 'lastSyncedAt', $4::text, 'status', 'connected'), version = version + 1
       WHERE sub_account_id = $1 AND id = $2 AND data->>'status' IN ('connected', $6)"
                .to_owned(),
            vec![Param::from(conn.sub_account_id.as_str()), Param::from(conn.id.as_str()), Param::json(&Value::Array(busy.clone())), Param::from(iso_ms(platform.now())), Param::json(&Value::Array(changed)), Param::from(conn.get("status"))],
        )
        .await?;
        if saved == 0 {
            continue;
        }
        if conn.get("status") == "broken" {
            let user = conn.user_id().to_owned();
            let sub = conn.sub_account_id.clone();
            database.system(|db| async move { unpark(&db, &sub, &user).await }).await?;
        }
        if let Some((from, to)) = freed_busy(&conn.data, platform.now(), &busy) {
            sys(
                database,
                "SELECT calendars_recheck_clashes_in($1::uuid, ARRAY[$2::uuid], ARRAY[$3::uuid], $4::timestamptz, $5::timestamptz)".to_owned(),
                vec![Param::from(conn.account_id.as_str()), Param::from(conn.sub_account_id.as_str()), Param::from(conn.user_id()), Param::from(iso_ms(from)), Param::from(iso_ms(to))],
            )
            .await?;
        }
        if asked.offers(OutsideMethod::Push) {
            series_come_into_window(database, &conn, &rows, now).await?;
        }
    }
    Ok(())
}

pub async fn notice(platform: &Platform, name: &str, account: &str, revoked: bool) -> Result<(), Error> {
    let providers = providers_of(&platform.seams);
    match providers.get(name) {
        Some(provider) => sync_account(platform, name, provider, account, revoked).await,
        None => Ok(()),
    }
}

pub(crate) fn listen_for_notices(platform: &Platform) {
    for (name, provider) in providers_of(&platform.seams) {
        if !provider.offers(OutsideMethod::OnNotice) {
            continue;
        }
        let platform = platform.clone();
        let named = name.clone();
        let asked = provider.clone();
        let listener: madops_base::seams::calendar_providers::NoticeListener = Arc::new(move |notice: Notice| {
            let platform = platform.clone();
            let named = named.clone();
            let asked = asked.clone();
            Box::pin(async move {
                if let Err(error) = sync_account(&platform, &named, &asked, &notice.account, notice.revoked).await {
                    on_error(&error);
                }
            })
        });
        let _ = provider.on_notice(listener);
    }
}

static WRITES: LazyLock<Mutex<HashMap<String, Vec<Instant>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn write_left(connection: &str) -> bool {
    let mut times = WRITES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let since = Instant::now().checked_sub(WRITE_WINDOW);
    let recent: Vec<Instant> = times.get(connection).cloned().unwrap_or_default().into_iter().filter(|t| since.is_none_or(|s| *t > s)).collect();
    let left = recent.len() < WRITES_PER_SECOND;
    if recent.is_empty() {
        times.remove(connection);
    } else {
        times.insert(connection.to_owned(), recent);
    }
    left
}

fn wrote(connection: &str) {
    WRITES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(connection.to_owned()).or_default().push(Instant::now());
}

fn occurrence_ref(booking_id: &str, date: &str, ids: &Map<String, Value>, primary: Option<&str>) -> String {
    let own = match primary {
        None => ids.is_empty(),
        Some(primary) => ids.get(date).and_then(Value::as_str) == Some(primary),
    };
    if own { booking_id.to_owned() } else { format!("{booking_id}:{date}") }
}

struct NewBooking {
    private_copy: bool,
    sub_account_id: String,
    id: String,
    sync_attempts: i64,
    status: String,
    start_at: i64,
    end_at: i64,
    recurrence: Option<SeriesRule>,
    recurrence_raw: Value,
    exceptions: Vec<SeriesException>,
    exceptions_raw: Value,
    user_ids: Vec<String>,
    location: Value,
    name: Option<String>,
    outside_event_id: Option<String>,
    outside_event_ids: Map<String, Value>,
    outside_event_at: Map<String, Value>,
    outside_calendar: Option<CopyHome>,
    trashed: bool,
}

impl NewBooking {
    fn of(row: &Row) -> Self {
        let recurrence_raw = row.value("recurrence");
        let exceptions_raw = row.value("exceptions");
        NewBooking {
            private_copy: row.bool("privateCopy") == Some(true),
            sub_account_id: row.string("sub_account_id"),
            id: row.string("id"),
            sync_attempts: row.i64("sync_attempts").unwrap_or(0),
            status: row.string("status"),
            start_at: row.ms("start_at").unwrap_or(0),
            end_at: row.ms("end_at").unwrap_or(0),
            recurrence: SeriesRule::from_value(&recurrence_raw),
            recurrence_raw,
            exceptions: SeriesException::list(&exceptions_raw),
            exceptions_raw,
            user_ids: strings(&row.value("user_ids")),
            location: row.value("location"),
            name: row.str("name"),
            outside_event_id: row.str("outside_event_id"),
            outside_event_ids: object(row.value("outside_event_ids")),
            outside_event_at: object(row.value("outside_event_at")),
            outside_calendar: CopyHome::of(&row.value("outside_calendar")),
            trashed: row.bool("trashed") == Some(true),
        }
    }
    fn source<'a>(&'a self, status: &'a str) -> OccurrenceSource<'a> {
        OccurrenceSource { start_at: self.start_at, end_at: self.end_at, recurrence: self.recurrence.as_ref(), exceptions: &self.exceptions, status, reschedules: None }
    }
}

struct Dest {
    conn: usize,
    calendar: String,
}

struct CopyPlan {
    holder: Option<Dest>,
    dest: Option<Dest>,
}

fn copy_plan(conns: &[Conn], providers: &OutsideProviders, home: Option<&CopyHome>, copied: bool) -> CopyPlan {
    let target = receiving_of(conns, Some(providers));
    let at = match home {
        Some(home) => Some(home.clone()),
        None => match (&target, copied) {
            (Some((i, calendar)), true) => Some(CopyHome { connection: conns[*i].id.clone(), calendar: calendar.clone() }),
            _ => None,
        },
    };
    let holder = at.and_then(|at| conns.iter().position(|c| c.id == at.connection && c.is_calendar()).map(|conn| Dest { conn, calendar: at.calendar }));
    let dest = match &holder {
        Some(h) => Some(Dest { conn: h.conn, calendar: h.calendar.clone() }),
        None => target.map(|(conn, calendar)| Dest { conn, calendar }),
    };
    CopyPlan { holder, dest }
}

fn provider_for(providers: &OutsideProviders, conn: &Conn) -> Option<Arc<dyn OutsideProvider>> {
    providers.get(conn.provider()).map(|known| acting_for(known, &conn.sub_account_id))
}

async fn begin_meeting(database: &Database, b: &NewBooking, key: &str, again: bool) -> Result<bool, Error> {
    let claimed = sys_count(
        database,
        "UPDATE bookings SET outside_event_at = outside_event_at || jsonb_build_object($3::text, 'pending')
         WHERE sub_account_id = $1 AND id = $2 AND synced_at IS NULL AND location->>'videoUrl' IS NULL
           AND (outside_event_at ? $3::text) = $4"
            .to_owned(),
        vec![Param::from(b.sub_account_id.as_str()), Param::from(b.id.as_str()), Param::from(key), Param::from(again)],
    )
    .await?;
    Ok(claimed == 1)
}

async fn push_copy(database: &Database, conn: &Conn, calendar: &str, provider: &Arc<dyn OutsideProvider>, event: &OurEvent, again: bool) -> Result<Pushed, OutsideError> {
    let record = |refused: bool| {
        let sub = conn.sub_account_id.clone();
        let id = conn.id.clone();
        let calendar = calendar.to_owned();
        async move {
            sys_count(
                database,
                r#"UPDATE calendar_objects SET data = CASE WHEN $4 THEN data || '{"writeRefused":true}'::jsonb ELSE data - 'writeRefused' END, version = version + 1
     WHERE sub_account_id = $1 AND id = $2 AND deleted_at IS NULL AND data->>'status' = 'connected'
       AND data->'calendars' @> jsonb_build_array(jsonb_build_object('id', $3::text, 'receivesBookings', true))
       AND (data ? 'writeRefused') <> $4"#
                    .to_owned(),
                vec![Param::from(sub), Param::from(id), Param::from(calendar), Param::from(refused)],
            )
            .await
        }
    };
    let pushed = provider.push(conn.account(), calendar, event, Some(Again { again: Some(again) })).await;
    match pushed {
        None => Err(OutsideError::Other(Error::other("provider.push is not a function"))),
        Some(Err(error)) => {
            if write_refused(&error) {
                record(true).await.map_err(OutsideError::Other)?;
            }
            Err(error)
        }
        Some(Ok(copy)) => {
            record(false).await.map_err(OutsideError::Other)?;
            Ok(copy)
        }
    }
}

struct SeriesOutside {
    ids: Map<String, Value>,
    at: Map<String, Value>,
    primary: Option<String>,
    home: Option<CopyHome>,
    more: bool,
    later: bool,
    park: bool,
    refused: Option<usize>,
    sign_in_refused: bool,
    retry_after: i64,
}

enum Step {
    Done,
    Failed(OutsideError),
}

#[allow(clippy::too_many_arguments)]
async fn series_outside(database: &Database, providers: &OutsideProviders, b: &NewBooking, status: &str, conns: &[Conn], broken: &HashSet<String>, now: i64, video_url: Option<&str>) -> Result<SeriesOutside, Error> {
    let mut primary = b.outside_event_id.clone();
    let all: Vec<OccurrenceRead> = occurrences_read(&b.source(status), None)?;
    let first = all.first().and_then(|o| o.original_date.clone());
    let mut out = SeriesOutside { ids: b.outside_event_ids.clone(), at: b.outside_event_at.clone(), primary: primary.clone(), home: b.outside_calendar.clone(), more: false, later: false, park: false, refused: None, sign_in_refused: false, retry_after: 0 };
    if let (Some(p), true, Some(first)) = (&primary, out.ids.is_empty(), &first) {
        out.ids.insert(first.clone(), json!(p));
    }
    let live: Vec<&OccurrenceRead> = if status == "cancelled" { Vec::new() } else { all.iter().filter(|o| !o.cancelled && o.original_date.is_some()).collect() };
    let plan = copy_plan(conns, providers, b.outside_calendar.as_ref(), primary.is_some() || !out.ids.is_empty());
    let stays: HashSet<&str> = live.iter().filter_map(|o| o.original_date.as_deref()).collect();
    let gone: Vec<String> = out.ids.keys().filter(|date| !stays.contains(date.as_str())).cloned().collect();
    let (from, to) = window_of(now);
    let meeting_version = match video_url.filter(|u| !u.is_empty()) {
        Some(url) => format!("/{}", sha256_hex(url)),
        None => String::new(),
    };
    let version = |start: i64, end: i64| format!("{}{meeting_version}", times_of(start, end));
    let mut due: Vec<&OccurrenceRead> = live.iter().copied().filter(|o| o.end > from && o.start < to && out.at.get(o.original_date.as_deref().unwrap_or("")).and_then(Value::as_str) != Some(version(o.start, o.end).as_str())).collect();
    due.sort_by_key(|o| o.start);
    if gone.is_empty() && due.is_empty() {
        return Ok(out);
    }
    if !gone.is_empty() && plan.holder.as_ref().is_some_and(|h| broken.contains(&conns[h.conn].id)) {
        out.park = true;
        return Ok(out);
    }
    let mut writing: Option<usize>;
    let step: Step = 'run: {
        if let Some(holder) = plan.holder.as_ref().filter(|_| !gone.is_empty()) {
            let conn = &conns[holder.conn];
            let provider = provider_for(providers, conn);
            writing = Some(holder.conn);
            for date in &gone {
                let Some(provider) = provider.as_ref().filter(|p| p.offers(OutsideMethod::Remove)) else { break };
                if !write_left(&conn.id) {
                    out.more = true;
                    return Ok(out);
                }
                let removed = provider.remove(conn.account(), &holder.calendar, &occurrence_ref(&b.id, date, &out.ids, primary.as_deref())).await;
                wrote(&conn.id);
                if let Some(Err(error)) = removed {
                    if failure_of(&error) != Failure::Skipped {
                        break 'run Step::Failed(error);
                    }
                    on_error(&error);
                }
                out.ids.shift_remove(date);
                out.at.shift_remove(date);
            }
        }
        let Some(dest) = plan.dest.as_ref().filter(|_| !due.is_empty()) else { return Ok(out) };
        let conn = &conns[dest.conn];
        if broken.contains(&conn.id) {
            out.park = true;
            return Ok(out);
        }
        let Some(provider) = provider_for(providers, conn).filter(|p| p.offers(OutsideMethod::Push)) else { return Ok(out) };
        out.home = Some(CopyHome { connection: conn.id.clone(), calendar: dest.calendar.clone() });
        writing = Some(dest.conn);
        for o in &due {
            let date = o.original_date.clone().unwrap_or_default();
            if !write_left(&conn.id) {
                out.more = true;
                return Ok(out);
            }
            let our_id = occurrence_ref(&b.id, &date, &out.ids, primary.as_deref());
            let again = out.ids.contains_key(&date) || b.sync_attempts > 1;
            let event = OurEvent {
                our_id: our_id.clone(),
                video_url: video_url.filter(|u| !u.is_empty()).map(str::to_owned),
                private: if b.private_copy { Some(true) } else { None },
                title: b.name.clone().unwrap_or_else(|| "Appointment".to_owned()),
                start: iso_ms(o.start),
                end: iso_ms(o.end),
            };
            let pushed = push_copy(database, conn, &dest.calendar, &provider, &event, again).await;
            wrote(&conn.id);
            let event_id = match pushed {
                Ok(pushed) => pushed.event_id,
                Err(error) => {
                    if failure_of(&error) != Failure::Skipped {
                        break 'run Step::Failed(error);
                    }
                    on_error(&error);
                    out.at.insert(date.clone(), json!(version(o.start, o.end)));
                    continue;
                }
            };
            out.ids.insert(date.clone(), json!(event_id));
            out.at.insert(date.clone(), json!(version(o.start, o.end)));
            if our_id == b.id {
                primary = Some(event_id);
            }
            out.primary = primary.clone();
        }
        Step::Done
    };
    if let Step::Failed(error) = step {
        let failure = failure_of(&error);
        if failure != Failure::Broken {
            if failure != Failure::Later {
                on_error(&error);
            }
            out.later = true;
            out.retry_after = retry_after_of(&error);
            return Ok(out);
        }
        out.refused = writing;
        out.sign_in_refused = sign_in_refused(&error);
        out.park = true;
    }
    Ok(out)
}

const OWNER_WORKS_HERE: &str = "EXISTS (SELECT 1 FROM users u WHERE u.account_id = calendar_objects.account_id AND u.id::text = calendar_objects.data->>'userId' AND u.deactivated_at IS NULL
       AND (u.reach = 'all' OR (u.reach = 'chosen' AND EXISTS (SELECT 1 FROM user_reach r WHERE r.sub_account_id = calendar_objects.sub_account_id AND r.account_id = u.account_id AND r.user_id = u.id))))";

const SYNC_CONNECTION: &str = "kind = 'calendar-connection' AND deleted_at IS NULL AND data->>'status' IN ('connected', 'broken')";

async fn connections_of(database: &Database, sub_account_id: &str, user_id: &str) -> Result<Vec<Conn>, Error> {
    let found = sys(
        database,
        format!(
            "SELECT sub_account_id, account_id, id, data FROM calendar_objects WHERE sub_account_id = $1 AND {SYNC_CONNECTION} AND data->>'userId' = $2 AND {OWNER_WORKS_HERE}
     ORDER BY (data->>'kind' = 'video') DESC, created_at, id"
        ),
        vec![Param::from(sub_account_id), Param::from(user_id)],
    )
    .await?;
    Ok(found.iter().map(Conn::of).collect())
}

async fn leave_calendar(database: &Database, providers: &OutsideProviders, b: &NewBooking, conns: &[Conn], round: &mut Round) -> Result<bool, Error> {
    let Some(home) = b.outside_calendar.as_ref().filter(|h| !conns.iter().any(|c| c.id == h.connection)) else { return Ok(false) };
    let sql = format!("SELECT sub_account_id, account_id, id, data FROM calendar_objects WHERE sub_account_id = $1 AND {SYNC_CONNECTION} AND id = $2::uuid");
    let found = sys(database, sql, vec![Param::from(b.sub_account_id.as_str()), Param::from(home.connection.as_str())]).await?;
    let Some(conn) = found.first().map(Conn::of).filter(|c| c.get("status") != "broken") else { return Ok(false) };
    let Some(provider) = provider_for(providers, &conn).filter(|p| p.offers(OutsideMethod::Remove)) else { return Ok(false) };
    if let Some(Err(error)) = provider.remove(conn.account(), &home.calendar, &b.id).await {
        round.failed(database, &mut HashSet::new(), &conn, &error).await?;
        return Ok(false);
    }
    Ok(true)
}

struct Round {
    later: bool,
    retry_after: i64,
    park: bool,
}

impl Round {
    async fn failed(&mut self, database: &Database, broken: &mut HashSet<String>, conn: &Conn, error: &OutsideError) -> Result<(), Error> {
        let failure = failure_of(error);
        if failure == Failure::Skipped || failure == Failure::Unknown {
            on_error(error);
        }
        if failure == Failure::Later || failure == Failure::Unknown {
            self.later = true;
            self.retry_after = self.retry_after.max(retry_after_of(error));
            return Ok(());
        }
        if failure == Failure::Skipped {
            return Ok(());
        }
        broken.insert(conn.id.clone());
        self.park = true;
        mark_broken(database, conn, sign_in_refused(error)).await
    }
}

fn claim_sql() -> String {
    format!(
        "WITH due AS (
       SELECT b.sub_account_id, b.id,
              b.sync_attempts = 0 AND b.outside_event_id IS NULL AND b.outside_event_ids = '{{}}'::jsonb
              AND (b.status <> 'cancelled' OR b.location->>'videoUrl' IS NULL)
              AND NOT EXISTS (
                SELECT 1 FROM calendar_objects c
                WHERE c.sub_account_id = b.sub_account_id AND c.account_id = b.account_id
                  AND {SYNC_CONNECTION} AND c.data->>'userId' = b.user_ids[1]::text
              ) AS quiet
       FROM bookings b
       JOIN (SELECT t.* FROM (SELECT DISTINCT account_id, sub_account_id FROM bookings WHERE synced_at IS NULL) s, LATERAL (
               SELECT ctid AS place, created_at, row_number() OVER (ORDER BY created_at) AS nth FROM bookings
                WHERE sub_account_id = s.sub_account_id AND synced_at IS NULL AND (sync_claimed_until IS NULL OR sync_claimed_until < now()) ORDER BY created_at LIMIT 50) t
              WHERE tenancy.sub_account_live(s.account_id, s.sub_account_id) ORDER BY nth, created_at LIMIT 50) turn ON turn.place = b.ctid
       WHERE b.synced_at IS NULL AND (b.sync_claimed_until IS NULL OR b.sync_claimed_until < now())
       ORDER BY turn.nth, b.created_at FOR UPDATE OF b SKIP LOCKED
     ), claimed AS (
       UPDATE bookings b SET sync_claimed_until = CASE WHEN NOT due.quiet THEN now() + make_interval(secs => {CLAIM_SECONDS}) END,
         synced_at = CASE WHEN due.quiet THEN now() END, sync_attempts = b.sync_attempts + 1
       FROM due WHERE b.sub_account_id = due.sub_account_id AND b.id = due.id
       RETURNING due.quiet, b.account_id, b.sub_account_id, b.id, b.status, b.start_at, b.end_at, b.user_ids, b.location, b.calendar_id, b.created_at, b.sync_attempts, b.outside_event_id,
         b.recurrence, b.exceptions, b.outside_event_ids, b.outside_event_at, b.outside_calendar,
         EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = b.sub_account_id AND r.account_id = b.account_id AND r.kind = 'booking' AND r.id = b.id AND r.deleted_at IS NOT NULL) AS trashed
     )
     SELECT claimed.*, (c.data->>'outsideTitle' = 'busy') IS TRUE AS \"privateCopy\", CASE WHEN c.data->>'outsideTitle' = 'busy' THEN 'Busy' ELSE c.data->>'name' END AS name FROM claimed JOIN calendar_objects c ON c.sub_account_id = claimed.sub_account_id AND c.id = claimed.calendar_id
     WHERE NOT claimed.quiet ORDER BY claimed.created_at"
    )
}

static RUNNING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

pub async fn sync_round(platform: &Platform) -> Result<(), Error> {
    let Ok(_running) = RUNNING.try_lock() else { return Ok(()) };
    push_new(platform).await
}

async fn push_new(platform: &Platform) -> Result<(), Error> {
    let database = &platform.database;
    let providers = providers_of(&platform.seams);
    let claimed = sys(database, claim_sql(), Vec::new()).await?;
    'bookings: for row in &claimed {
        let mut b = NewBooking::of(row);
        let mut outside_event_id: Option<String> = None;
        let had: Option<String> = str_at(&b.location, "videoUrl").map(str::to_owned);
        let mut video_url = had.clone();
        let mut drop_link = false;
        let mut round = Round { later: false, retry_after: 0, park: false };
        let mut home = b.outside_calendar.clone();
        let mut requested_meeting = false;
        let user = b.user_ids.first().cloned();
        let single = b.recurrence_raw.is_null();
        let gone = b.status == "cancelled" || b.trashed;
        let waiting = (!gone && had.is_none() && str_at(&b.location, "kind") == Some("video")).then(|| {
            let place = RecordPlace { account_id: row.string("account_id"), sub_account_id: b.sub_account_id.clone() };
            (TenantContext::new(&place.account_id, Some(place.sub_account_id.clone()), Principal::new(PrincipalKind::System, "calendars.sync"), 1), place, b.id.clone())
        });
        let conns = match &user {
            None => Vec::new(),
            Some(user) => connections_of(database, &b.sub_account_id, user).await?,
        };
        let mut broken: HashSet<String> = conns.iter().filter(|c| c.get("status") == "broken").map(|c| c.id.clone()).collect();
        if single && leave_calendar(database, &providers, &b, &conns, &mut round).await? {
            b.outside_calendar = None;
            b.outside_event_id = None;
            home = None;
        }
        if user.is_some() && gone && ((single && b.outside_event_id.is_some()) || (had.is_some() && !b.trashed)) {
            if single && b.outside_event_id.is_some() {
                let plan = copy_plan(&conns, &providers, b.outside_calendar.as_ref(), true);
                if let Some(holder) = plan.holder {
                    let conn = &conns[holder.conn];
                    let provider = provider_for(&providers, conn);
                    if broken.contains(&conn.id) {
                        round.park = true;
                    } else if let Some(provider) = provider.filter(|p| p.offers(OutsideMethod::Remove)) {
                        if let Some(Err(error)) = provider.remove(conn.account(), &holder.calendar, &b.id).await {
                            round.failed(database, &mut broken, conn, &error).await?;
                        }
                    }
                }
            }
            for conn in &conns {
                let provider = provider_for(&providers, conn);
                let Some(provider) = provider.filter(|p| p.offers(OutsideMethod::EndMeeting)) else { continue };
                let Some(url) = had.as_ref().filter(|_| conn.is_video() && !b.trashed) else { continue };
                if broken.contains(&conn.id) {
                    round.park = true;
                    continue;
                }
                if let Some(Err(error)) = provider.end_meeting(conn.account(), &BookedMeeting { booking_id: b.id.clone(), url: url.clone() }).await {
                    round.failed(database, &mut broken, conn, &error).await?;
                }
            }
            drop_link = had.is_some() && !round.later && !round.park && !b.trashed;
        }
        if user.is_some() && !gone {
            let title = b.name.clone().unwrap_or_else(|| "Appointment".to_owned());
            let start = iso_ms(b.start_at);
            let end = iso_ms(b.end_at);
            let location_provider = str_at(&b.location, "provider");
            for conn in &conns {
                let Some(known) = providers.get(conn.provider()) else { continue };
                if !conn.is_video() {
                    continue;
                }
                let provider = acting_for(known, &conn.sub_account_id);
                let video_here = location_provider.is_none() || location_provider == Some(conn.provider());
                let makes = provider.offers(OutsideMethod::Meeting) && str_at(&b.location, "kind") == Some("video") && video_url.is_none() && video_here;
                let moves = !makes && provider.offers(OutsideMethod::MoveMeeting) && had.is_some() && video_here;
                if !makes && !moves {
                    continue;
                }
                if broken.contains(&conn.id) {
                    round.park = true;
                    continue;
                }
                let outcome = if makes {
                    let key = format!("meeting:{}", conn.id);
                    let again = b.outside_event_at.contains_key(&key);
                    if !begin_meeting(database, &b, &key, again).await? {
                        continue 'bookings;
                    }
                    requested_meeting = true;
                    let booking = MeetingBooking { booking_id: b.id.clone(), title: title.clone(), start: start.clone(), end: end.clone() };
                    match provider.meeting(conn.account(), &booking, Some(Again { again: Some(again) })).await {
                        Some(Ok(meeting)) => {
                            b.outside_event_at.shift_remove(&key);
                            video_url = Some(meeting.url);
                            Ok(())
                        }
                        Some(Err(error)) => {
                            match failure_of(&error) {
                                Failure::Broken if !again => {}
                                Failure::Later if b.sync_attempts < 3 => {
                                    b.outside_event_at.insert(key, json!("pending"));
                                }
                                _ => {
                                    b.outside_event_at.insert(key, json!("failed"));
                                }
                            }
                            Err(error)
                        }
                        None => Ok(()),
                    }
                } else {
                    let url = had.clone().unwrap_or_default();
                    match provider.move_meeting(conn.account(), &MovedMeeting { booking_id: b.id.clone(), url, title: title.clone(), start: start.clone(), end: end.clone() }).await {
                        Some(Err(error)) => Err(error),
                        _ => Ok(()),
                    }
                };
                if let Err(error) = outcome {
                    round.failed(database, &mut broken, conn, &error).await?;
                }
            }
            if single {
                let plan = copy_plan(&conns, &providers, b.outside_calendar.as_ref(), b.outside_event_id.is_some());
                if let Some(dest) = plan.dest {
                    let conn = &conns[dest.conn];
                    if broken.contains(&conn.id) {
                        round.park = true;
                    } else if let Some(provider) = provider_for(&providers, conn).filter(|p| p.offers(OutsideMethod::Push)) {
                        let event = OurEvent {
                            our_id: b.id.clone(),
                            video_url: if b.private_copy { None } else { video_url.clone().filter(|u| !u.is_empty()) },
                            private: if b.private_copy { Some(true) } else { None },
                            title: title.clone(),
                            start: start.clone(),
                            end: end.clone(),
                        };
                        let again = b.sync_attempts > 1 || b.outside_event_id.is_some();
                        match push_copy(database, conn, &dest.calendar, &provider, &event, again).await {
                            Ok(pushed) => {
                                outside_event_id = Some(pushed.event_id);
                                home = Some(CopyHome { connection: conn.id.clone(), calendar: dest.calendar.clone() });
                            }
                            Err(error) => round.failed(database, &mut broken, conn, &error).await?,
                        }
                    }
                }
            }
        }
        let series = if !single && user.is_some() {
            let status = if b.trashed { "cancelled" } else { b.status.as_str() };
            let meeting = if b.private_copy { None } else { video_url.as_deref() };
            Some(series_outside(database, &providers, &b, status, &conns, &broken, platform.now(), meeting).await?)
        } else {
            None
        };
        if let Some(series) = &series {
            outside_event_id = series.primary.clone();
            round.later = round.later || series.later;
            round.retry_after = round.retry_after.max(series.retry_after);
            round.park = round.park || series.park;
            home = series.home.clone();
            if let Some(refused) = series.refused {
                mark_broken(database, &conns[refused], series.sign_in_refused).await?;
            }
        }
        let (ids, at) = match &series {
            Some(series) => (Param::json(&Value::Object(series.ids.clone())), Param::json(&Value::Object(series.at.clone()))),
            None if requested_meeting => (Param::Null, Param::json(&Value::Object(b.outside_event_at))),
            None => (Param::Null, Param::Null),
        };
        let home_json = home.as_ref().map_or(Param::Null, |h| Param::json(&h.to_json()));
        let linked = video_url.is_some();
        let sub = Param::from(b.sub_account_id.as_str());
        let id = Param::from(b.id.as_str());
        let outside = Param::from(outside_event_id.clone());
        let video = Param::from(video_url.clone());
        if series.as_ref().is_some_and(|s| s.more) && !round.later && !round.park {
            sys_count(
                database,
                format!(
                    "UPDATE bookings SET outside_event_id = coalesce($3, outside_event_id), outside_event_ids = $4::jsonb, outside_event_at = $5::jsonb,
           location = CASE WHEN $6::text IS NULL THEN location ELSE location || jsonb_build_object('videoUrl', $6::text) END,
           outside_calendar = $7::jsonb, sync_claimed_until = now() + make_interval(secs => {ROUND_GAP_SECONDS}), sync_attempts = 0
         WHERE sub_account_id = $1 AND id = $2"
                ),
                vec![sub, id, outside, ids, at, video, home_json],
            )
            .await?;
            stop_waiting(database, waiting.as_ref(), linked).await?;
            continue;
        }
        if round.later || round.park {
            sys_count(
                database,
                format!(
                    "UPDATE bookings SET outside_event_id = coalesce($3, outside_event_id),
           location = CASE WHEN $4::text IS NULL THEN location ELSE location || jsonb_build_object('videoUrl', $4::text) END,
           outside_event_ids = coalesce($5::jsonb, outside_event_ids), outside_event_at = coalesce($6::jsonb, outside_event_at), outside_calendar = $7::jsonb,
           sync_claimed_until = CASE WHEN $8::boolean THEN '{PARKED}'::timestamptz ELSE greatest(sync_claimed_until, now() + make_interval(secs => $9::int)) END
         WHERE sub_account_id = $1 AND id = $2"
                ),
                vec![sub, id, outside, video, ids, at, home_json, Param::from(round.park && !round.later), Param::from(round.retry_after)],
            )
            .await?;
            stop_waiting(database, waiting.as_ref(), linked).await?;
            continue;
        }
        sys_count(
            database,
            "UPDATE bookings SET sync_claimed_until = NULL, outside_event_id = coalesce($3, outside_event_id),
         synced_at = CASE WHEN date_trunc('milliseconds', start_at) = $5 AND date_trunc('milliseconds', end_at) = $6 AND status = $7
           AND recurrence IS NOT DISTINCT FROM $9::jsonb AND exceptions = $10::jsonb
           AND EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = bookings.sub_account_id AND r.account_id = bookings.account_id AND r.kind = 'booking' AND r.id = bookings.id AND r.deleted_at IS NOT NULL) = $13
           AND (SELECT (c.data->>'outsideTitle' = 'busy') IS TRUE FROM calendar_objects c WHERE c.sub_account_id = bookings.sub_account_id AND c.id = bookings.calendar_id) IS NOT DISTINCT FROM $15
           THEN now() ELSE synced_at END,
         location = CASE WHEN $8 THEN location || '{\"videoUrl\": null}'::jsonb WHEN $4::text IS NULL THEN location ELSE location || jsonb_build_object('videoUrl', $4::text) END,
         outside_event_ids = coalesce($11::jsonb, outside_event_ids), outside_event_at = coalesce($12::jsonb, outside_event_at), outside_calendar = $14::jsonb
       WHERE sub_account_id = $1 AND id = $2"
                .to_owned(),
            vec![
                sub,
                id,
                outside,
                video,
                Param::from(iso_ms(b.start_at)),
                Param::from(iso_ms(b.end_at)),
                Param::from(b.status.as_str()),
                Param::from(drop_link),
                if b.recurrence_raw.is_null() { Param::Null } else { Param::json(&b.recurrence_raw) },
                Param::json(&b.exceptions_raw),
                ids,
                at,
                Param::from(b.trashed),
                home_json,
                Param::from(b.private_copy),
            ],
        )
        .await?;
        stop_waiting(database, waiting.as_ref(), linked).await?;
    }
    Ok(())
}

pub fn kind_name(kind: OutsideKind) -> &'static str {
    match kind {
        OutsideKind::Calendar => "calendar",
        OutsideKind::Video => "video",
    }
}

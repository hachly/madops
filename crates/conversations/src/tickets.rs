// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::fields::{FieldDef, LoadFields, hidden_keys, load_fields, values_by_key};
use madops_base::record::hooks::seen_ids;
use madops_base::record::state::{
    RecordUndoTarget, Restored, SaveOptions, StateChange, bump_versions, find_records,
    lock_records, save_states, state_of,
};
use madops_base::record::{Place, changed};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, cancel_events, schedule_event};
use madops_base::shared::js::slice;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::BoxFuture;
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};

use crate::sla::{BusinessHours, add_business_minutes, always_open, business_minutes_between};
use crate::store::{message_sight_sql, seen_contacts};
use crate::util::{Row, arr, get, id_of, iso_at, ms, one_of, p, pv, rows_of, s, text, version};

pub const TICKET_KIND: &str = "ticket";

pub type TicketRow = Row;

pub const NO_SUBJECT: &str = "Ticket";

pub fn subject_of(message: Option<&Row>) -> String {
    let words = |column: &str| {
        let said = message.and_then(|m| text(m, column)).unwrap_or_default();
        said.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let said = [words("subject"), words("body")]
        .into_iter()
        .find(|w| !w.is_empty())
        .unwrap_or_else(|| NO_SUBJECT.to_owned());
    slice(&said, 0, Some(200))
}

pub const TICKET_COLUMNS: &str = "t.id, t.conversation_id, t.contact_id, t.subject, t.status, t.priority, t.assignee_id, t.response_due_at, t.response_at,
  t.resolution_due_at, t.resolution_at, t.waiting_since, t.solved_at, t.paused_minutes, t.mailbox_ids, t.created_at, r.deleted_at, r.version";

fn place3(place: &Place, third: impl Into<Param>) -> Vec<Param> {
    vec![
        p(place.sub_account_id.as_str()),
        p(place.account_id.as_str()),
        third.into(),
    ]
}

pub async fn ticket_row(
    db: &Db,
    place: &Place,
    id: &str,
    lock: bool,
) -> Result<Option<TicketRow>, Error> {
    if lock {
        lock_records(db, place, &[id.to_owned()]).await?;
    }
    let sql = format!(
        "SELECT {TICKET_COLUMNS} FROM tickets t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
       WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = $3 {}",
        if lock { "FOR UPDATE OF t" } else { "" }
    );
    one_of(db, &sql, &place3(place, id)).await
}

pub async fn tickets_seen(
    ctx: &Ctx,
    place: &Place,
    ids: &[String],
) -> Result<HashSet<String>, Error> {
    let Some(db) = ctx.db.as_ref() else {
        return Ok(HashSet::new());
    };
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let found = rows_of(db, "SELECT id, contact_id FROM tickets WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &place3(place, arr(ids))).await?;
    let contacts: Vec<String> = found.iter().map(|t| s(t, "contact_id")).collect();
    let seen = seen_contacts(ctx, db, place, &contacts).await?;
    Ok(found
        .iter()
        .filter(|t| seen.contains(&s(t, "contact_id")))
        .map(id_of)
        .collect())
}

pub struct NewTicket<'a> {
    pub conversation_id: &'a str,
    pub contact_id: &'a str,
    pub subject: &'a str,
    pub priority: &'a str,
    pub assignee_id: Option<&'a str>,
    pub mailbox_ids: &'a [String],
    pub opened_at: i64,
}

pub async fn insert_ticket(db: &Db, place: &Place, t: NewTicket<'_>) -> Result<TicketRow, Error> {
    let id = new_id();
    let due = due_dates(
        policy_of(db, place).await?.as_ref(),
        t.priority,
        t.opened_at,
        0,
    );
    db.execute(&format!("INSERT INTO records (sub_account_id, account_id, kind, id) VALUES ($1, $2, '{TICKET_KIND}', $3)"), &place3(place, id.as_str())).await?;
    db.execute(&format!("INSERT INTO record_state (sub_account_id, account_id, record_id, kind) VALUES ($1, $2, $3, '{TICKET_KIND}')"), &place3(place, id.as_str())).await?;
    db.execute(
        "INSERT INTO tickets (sub_account_id, account_id, id, conversation_id, contact_id, subject, priority, assignee_id, response_due_at, resolution_due_at, created_at, paused_minutes, mailbox_ids)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 0, $12::uuid[])",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(id.as_str()),
            p(t.conversation_id),
            p(t.contact_id),
            p(t.subject),
            p(t.priority),
            p(t.assignee_id),
            p(due.0.clone()),
            p(due.1.clone()),
            p(iso_ms(t.opened_at)),
            arr(t.mailbox_ids),
        ],
    )
    .await?;
    let row = ticket_row(db, place, &id, false)
        .await?
        .ok_or_else(|| Error::other("a new Ticket came back empty"))?;
    keep_sla_events(db, place, &row, t.opened_at).await?;
    Ok(row)
}

async fn ticket_of(
    db: &Db,
    place: &Place,
    conversation_id: &str,
    open: bool,
) -> Result<Option<TicketRow>, Error> {
    let sql = format!(
        "SELECT {TICKET_COLUMNS} FROM tickets t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
       WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.conversation_id = $3 {}AND r.deleted_at IS NULL{}ORDER BY t.created_at DESC LIMIT 1",
        if open { "AND t.status IN ('open', 'waiting') " } else { "" },
        if open { "\n       " } else { " " }
    );
    one_of(db, &sql, &place3(place, conversation_id)).await
}

pub async fn open_ticket_of(
    db: &Db,
    place: &Place,
    conversation_id: &str,
) -> Result<Option<TicketRow>, Error> {
    ticket_of(db, place, conversation_id, true).await
}

pub async fn latest_ticket_of(
    db: &Db,
    place: &Place,
    conversation_id: &str,
) -> Result<Option<TicketRow>, Error> {
    ticket_of(db, place, conversation_id, false).await
}

fn iso_or_null(t: &TicketRow, column: &str) -> Value {
    iso_at(t, column).map_or(Value::Null, Value::String)
}

pub fn ticket_snapshot(t: &TicketRow, fields: Option<&Value>) -> Value {
    let mut out = Map::new();
    out.insert("conversationId".into(), get(t, "conversation_id").clone());
    out.insert("contactId".into(), get(t, "contact_id").clone());
    out.insert("subject".into(), get(t, "subject").clone());
    out.insert("status".into(), get(t, "status").clone());
    out.insert("priority".into(), get(t, "priority").clone());
    out.insert("assigneeId".into(), get(t, "assignee_id").clone());
    out.insert("responseDueAt".into(), iso_or_null(t, "response_due_at"));
    out.insert("responseAt".into(), iso_or_null(t, "response_at"));
    out.insert(
        "resolutionDueAt".into(),
        iso_or_null(t, "resolution_due_at"),
    );
    out.insert("resolutionAt".into(), iso_or_null(t, "resolution_at"));
    out.insert("waitingSince".into(), iso_or_null(t, "waiting_since"));
    out.insert("solvedAt".into(), iso_or_null(t, "solved_at"));
    out.insert("pausedMinutes".into(), get(t, "paused_minutes").clone());
    out.insert("mailboxIds".into(), get(t, "mailbox_ids").clone());
    out.insert("deletedAt".into(), iso_or_null(t, "deleted_at"));
    if let Some(fields) = fields {
        out.insert("fields".into(), fields.clone());
    }
    Value::Object(out)
}

pub fn log_ticket(
    ctx: &Ctx,
    before: Option<&TicketRow>,
    after: &TicketRow,
    fields: Option<(&Value, &Value)>,
) {
    let before_value = before.map(|b| (ticket_snapshot(b, fields.map(|f| f.0)), version(b)));
    let after_value = ticket_snapshot(after, fields.map(|f| f.1));
    changed(
        ctx,
        TICKET_KIND,
        &id_of(after),
        before_value.as_ref().map(|(v, n)| (v, *n)),
        (&after_value, version(after)),
    );
}

fn typed(key: &str) -> Option<&'static str> {
    Some(match key {
        "subject" => "subject",
        "status" => "status",
        "priority" => "priority",
        "assigneeId" => "assignee_id",
        "responseDueAt" => "response_due_at",
        "responseAt" => "response_at",
        "resolutionDueAt" => "resolution_due_at",
        "resolutionAt" => "resolution_at",
        "waitingSince" => "waiting_since",
        "solvedAt" => "solved_at",
        "pausedMinutes" => "paused_minutes",
        "mailboxIds" => "mailbox_ids",
        _ => return None,
    })
}

pub(crate) fn defs_loader(
    db: &Db,
    place: &Place,
) -> impl Fn(String) -> BoxFuture<Result<Vec<FieldDef>, Error>> + Send + Sync + use<> {
    let db = db.clone();
    let place = place.clone();
    move |kind: String| {
        let db = db.clone();
        let place = place.clone();
        Box::pin(async move { load_fields(&db, &place, Some(&kind), LoadFields::default()).await })
            as BoxFuture<Result<Vec<FieldDef>, Error>>
    }
}

pub async fn write_ticket(
    db: &Db,
    place: &Place,
    id: &str,
    set: &Map<String, Value>,
    deleted_at: Option<Option<String>>,
    fields: Option<&Map<String, Value>>,
    now: Option<i64>,
) -> Result<TicketRow, Error> {
    let entries: Vec<(&'static str, &Value)> = set
        .iter()
        .filter_map(|(k, v)| typed(k).map(|c| (c, v)))
        .collect();
    if !entries.is_empty() {
        let assignments: Vec<String> = entries
            .iter()
            .enumerate()
            .map(|(i, (c, _))| format!("{c} = ${}", i + 4))
            .collect();
        let mut params = place3(place, id);
        params.extend(entries.iter().map(|(_, v)| pv(v)));
        db.execute(&format!("UPDATE tickets SET {}\n       WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", assignments.join(", ")), &params).await?;
    }
    let mut bumped = false;
    if deleted_at.is_some() || fields.is_some() {
        let found = find_records(db, place, &[id.to_owned()], true).await?;
        let record = found
            .get(id)
            .cloned()
            .ok_or_else(|| Error::other(format!("the Ticket {id} has no identity row")))?;
        let mut next = state_of(&record.shared());
        if let Some(deleted_at) = deleted_at {
            next.deleted_at = deleted_at;
        }
        if let Some(fields) = fields {
            next.fields = fields.clone();
        }
        let loader = defs_loader(db, place);
        let lines = save_states(
            db,
            place,
            &[StateChange { record, next }],
            &loader,
            SaveOptions::default(),
        )
        .await?;
        bumped = !lines.is_empty();
    }
    if !bumped {
        bump_versions(db, place, &[id.to_owned()]).await?;
    }
    let row = ticket_row(db, place, id, false)
        .await?
        .ok_or_else(|| Error::other(format!("the Ticket {id} is gone")))?;
    let now = match now {
        Some(now) => now,
        None => database_now(db).await?,
    };
    keep_sla_events(db, place, &row, now).await?;
    Ok(row)
}

pub const SLA_WARN_EVENT: &str = "tickets.sla-warning-due";
pub const SLA_WARN_TOOL: &str = "tickets.sla.warn";

async fn keep_sla_events(db: &Db, place: &Place, row: &TicketRow, now: i64) -> Result<(), Error> {
    let running = get(row, "deleted_at").is_null() && s(row, "status") == "open";
    let warn_minutes = if running {
        policy_of(db, place).await?.map_or(0, |p| p.warn_minutes)
    } else {
        0
    };
    let id = id_of(row);
    for target in ["response", "resolution"] {
        let due = ms(
            row,
            if target == "response" {
                "response_due_at"
            } else {
                "resolution_due_at"
            },
        );
        let met = get(
            row,
            if target == "response" {
                "response_at"
            } else {
                "resolution_at"
            },
        );
        let key = format!("ticket-sla:{id}:{target}");
        let warn_key = format!("ticket-sla-warn:{id}:{target}");
        match due {
            Some(due) if running && met.is_null() => {
                let due_at = iso_ms(due);
                let data = json!({
                    "ticketId": id, "conversationId": get(row, "conversation_id"), "contactId": get(row, "contact_id"), "status": get(row, "status"),
                    "priority": get(row, "priority"), "assigneeId": get(row, "assignee_id"), "target": target, "dueAt": due_at,
                });
                schedule_event(
                    db,
                    &ScheduledEventInput {
                        record_kind: Some(TICKET_KIND.to_owned()),
                        record_id: Some(id.clone()),
                        data: data.as_object().cloned(),
                        now: Some(now),
                        ..ScheduledEventInput::new(
                            key.clone(),
                            "tickets.sla-missed",
                            EventAt::Ms(due),
                        )
                    },
                )
                .await?;
                let warn_at = due - warn_minutes * 60_000;
                if warn_minutes > 0 && due > now {
                    let data = json!({ "ticketId": id, "target": target, "dueAt": due_at });
                    schedule_event(
                        db,
                        &ScheduledEventInput {
                            record_kind: Some(TICKET_KIND.to_owned()),
                            record_id: Some(id.clone()),
                            data: data.as_object().cloned(),
                            now: Some(now),
                            tool: Some(SLA_WARN_TOOL.to_owned()),
                            ..ScheduledEventInput::new(
                                warn_key.clone(),
                                SLA_WARN_EVENT,
                                EventAt::Ms(warn_at.max(now)),
                            )
                        },
                    )
                    .await?;
                } else {
                    cancel_events(db, &warn_key).await?;
                }
            }
            _ => {
                cancel_events(db, &key).await?;
                cancel_events(db, &warn_key).await?;
            }
        }
    }
    Ok(())
}

pub struct TicketUndo;

#[async_trait]
impl RecordUndoTarget for TicketUndo {
    async fn lock_version(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
    ) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, place, &[record_id.to_owned()])
            .await?
            .get(record_id)
            .copied())
    }

    async fn restore(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        state: &Value,
        _was: Option<&Value>,
        _ctx: Option<&Ctx>,
    ) -> Result<Restored, Error> {
        let Value::Object(snapshot) = state else {
            let now = iso_ms(database_now(db).await?);
            let row = write_ticket(
                db,
                place,
                record_id,
                &Map::new(),
                Some(Some(now)),
                None,
                None,
            )
            .await?;
            return Ok(Restored {
                version: version(&row),
                also_changed: None,
                put: None,
            });
        };
        let deleted_at = snapshot
            .get("deletedAt")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let fields = snapshot.get("fields").and_then(Value::as_object);
        let row = write_ticket(
            db,
            place,
            record_id,
            snapshot,
            Some(deleted_at),
            fields,
            None,
        )
        .await?;
        Ok(Restored {
            version: version(&row),
            also_changed: None,
            put: None,
        })
    }

    async fn describe(
        &self,
        db: &Db,
        place: &Place,
        record_id: &str,
        _visibility: &RecordVisibility,
    ) -> Result<Option<String>, Error> {
        let Some(row) = ticket_row(db, place, record_id, false).await? else {
            return Ok(Some("it is gone".to_owned()));
        };
        Ok(Some(format!(
            "it is now \"{}\", {}, {} priority{}",
            s(&row, "subject"),
            s(&row, "status"),
            s(&row, "priority"),
            if get(&row, "deleted_at").is_null() {
                ""
            } else {
                ", in the trash"
            }
        )))
    }
}

#[derive(Clone, Debug)]
pub struct Policy {
    pub id: String,
    pub conversation_response_minutes: Option<f64>,
    pub tickets: Vec<Value>,
    pub hours_value: Value,
    pub hours: BusinessHours,
    pub warn_minutes: i64,
    pub version: i64,
}

pub async fn policy_of(db: &Db, place: &Place) -> Result<Option<Policy>, Error> {
    let row = one_of(
        db,
        "SELECT id, conversation_response_minutes, tickets, hours, warn_minutes, version FROM sla_policies WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    Ok(row.map(|row| {
        let hours_value = get(&row, "hours").clone();
        Policy {
            id: id_of(&row),
            conversation_response_minutes: get(&row, "conversation_response_minutes").as_f64(),
            tickets: get(&row, "tickets").as_array().cloned().unwrap_or_default(),
            hours: if hours_value.is_null() {
                always_open()
            } else {
                BusinessHours::from_value(&hours_value)
            },
            hours_value,
            warn_minutes: get(&row, "warn_minutes").as_f64().map_or(0, |n| n as i64),
            version: version(&row),
        }
    }))
}

const TARGETS: [(&str, &str, &str, &str); 2] = [
    (
        "response_at",
        "response_due_at",
        "responseDueAt",
        "responseMinutes",
    ),
    (
        "resolution_at",
        "resolution_due_at",
        "resolutionDueAt",
        "resolutionMinutes",
    ),
];

fn target_minutes(policy: &Policy, priority: &str, key: &str) -> Option<i64> {
    policy
        .tickets
        .iter()
        .find(|t| t.get("priority").and_then(Value::as_str) == Some(priority))?
        .get(key)?
        .as_f64()
        .map(|m| m as i64)
}

fn due_at(
    policy: Option<&Policy>,
    priority: &str,
    key: &str,
    opened_at: i64,
    paused_minutes: i64,
) -> Option<String> {
    let policy = policy?;
    let minutes = target_minutes(policy, priority, key)? + paused_minutes;
    add_business_minutes(opened_at, minutes as f64, &policy.hours).map(iso_ms)
}

fn due_dates(
    policy: Option<&Policy>,
    priority: &str,
    opened_at: i64,
    paused_minutes: i64,
) -> (Option<String>, Option<String>) {
    let [response, resolution] =
        TARGETS.map(|(_, _, _, key)| due_at(policy, priority, key, opened_at, paused_minutes));
    (response, resolution)
}

fn stopped_at(t: &TicketRow) -> Option<i64> {
    match s(t, "status").as_str() {
        "open" => None,
        "waiting" => ms(t, "waiting_since"),
        _ => ms(t, "resolution_at"),
    }
}

fn paused_minutes(policy: &Policy, t: &TicketRow) -> i64 {
    if let Some(kept) = get(t, "paused_minutes").as_f64() {
        return kept as i64;
    }
    let (opened_at, priority) = (ms(t, "created_at").unwrap_or(0), s(t, "priority"));
    TARGETS
        .iter()
        .filter_map(|(_, due, _, key)| {
            let minutes = target_minutes(policy, &priority, key)?;
            Some(business_minutes_between(opened_at, ms(t, due)?, &policy.hours) - minutes)
        })
        .fold(0, i64::max)
}

pub fn moved_to(
    policy: Option<&Policy>,
    t: &TicketRow,
    status: &str,
    priority: &str,
    now: i64,
) -> Map<String, Value> {
    let (was, was_priority) = (s(t, "status"), s(t, "priority"));
    let done = |status: &str| matches!(status, "solved" | "closed");
    let mut set = Map::new();
    if status != was {
        set.insert("status".into(), json!(status));
        if (status == "waiting") != (was == "waiting") {
            let since = (status == "waiting").then(|| iso_ms(now));
            set.insert("waitingSince".into(), json!(since));
        }
        if status == "solved" {
            set.insert("solvedAt".into(), json!(iso_ms(now)));
        }
        if done(status) && !done(&was) {
            set.insert("resolutionAt".into(), json!(iso_ms(now)));
        } else if done(&was) && !done(status) {
            set.insert("solvedAt".into(), Value::Null);
            set.insert("resolutionAt".into(), Value::Null);
        }
    }
    if priority != was_priority {
        set.insert("priority".into(), json!(priority));
    }
    let resumed = stopped_at(t).filter(|_| status != was && !(done(status) && done(&was)));
    let Some(policy) = policy.filter(|_| resumed.is_some() || priority != was_priority) else {
        return set;
    };
    let paused = paused_minutes(policy, t)
        + resumed.map_or(0, |since| business_minutes_between(since, now, &policy.hours));
    set.insert("pausedMinutes".into(), json!(paused));
    let opened_at = ms(t, "created_at").unwrap_or(0);
    let clock = stopped_at(t).unwrap_or(now);
    for (at, due, name, key) in TARGETS {
        let reopened = at == "resolution_at" && set.contains_key("resolutionAt");
        let met = !get(t, at).is_null() && !reopened;
        let missed = priority == was_priority && ms(t, due).is_some_and(|due| due < clock);
        if !met && !missed {
            let next = due_at(Some(policy), priority, key, opened_at, paused);
            set.insert(name.into(), json!(next));
        }
    }
    set
}

fn target(due: Option<i64>, at: Option<i64>, stopped: bool, clock: i64) -> Value {
    let due_at = due.map(iso_ms);
    if let Some(at) = at {
        let state = if due.is_some_and(|d| at > d) {
            "breached"
        } else {
            "met"
        };
        return json!({ "state": state, "dueAt": due_at, "at": iso_ms(at) });
    }
    let state = match due {
        None => "none",
        Some(due) if due < clock => "breached",
        Some(_) if stopped => "paused",
        Some(_) => "running",
    };
    json!({ "state": state, "dueAt": due_at, "at": null })
}

pub fn target_state(t: &TicketRow, which: &str, now: i64) -> Value {
    let (due, at) = if which == "response" {
        ("response_due_at", "response_at")
    } else {
        ("resolution_due_at", "resolution_at")
    };
    let stopped = s(t, "status") != "open";
    let clock = stopped_at(t).unwrap_or(now);
    target(ms(t, due), ms(t, at), stopped, clock)
}

pub async fn tickets_out(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    list: &[TicketRow],
    now: i64,
) -> Result<Vec<Value>, Error> {
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = list.iter().map(id_of).collect();
    let mut params = place3(place, arr(&ids));
    let sight = message_sight_sql(ctx, place, &mut params).await?;
    let messages = rows_of(
        db,
        &format!("SELECT m.id, m.ticket_id FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.ticket_id = ANY ($3::uuid[]) AND m.deleted_at IS NULL AND {sight} ORDER BY m.at, m.id"),
        &params,
    )
    .await?;
    let opened_by = rows_of(
        db,
        &format!(
            "SELECT DISTINCT ON (t.id) t.id, m.subject, m.body FROM tickets t
         JOIN messages m ON m.sub_account_id = t.sub_account_id AND m.account_id = t.account_id AND m.conversation_id = t.conversation_id AND m.mailbox_id = ANY (t.mailbox_ids)
       WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = ANY ($3::uuid[]) AND t.subject = '{NO_SUBJECT}' AND m.direction = 'inbound' AND m.at <= t.created_at AND m.deleted_at IS NULL AND {sight}
       ORDER BY t.id, m.at DESC, m.id DESC"
        ),
        &params,
    )
    .await?;
    let records = find_records(db, place, &ids, false).await?;
    let mut tag_ids: Vec<String> = Vec::new();
    for r in records.values() {
        for t in &r.tag_ids {
            if !tag_ids.contains(t) {
                tag_ids.push(t.clone());
            }
        }
    }
    let tags: std::collections::HashMap<String, String> =
        madops_base::record::tags::tags_by_ids(db, place, &tag_ids, false)
            .await?
            .into_iter()
            .map(|t| (t.id, t.name))
            .collect();
    let defs = load_fields(db, place, Some(TICKET_KIND), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    let linked = madops_base::record::attachments::linked_records(db, place, &ids).await?;
    let other_ids: Vec<String> = linked.values().flatten().map(|l| l.id.clone()).collect();
    let others = find_records(db, place, &other_ids, false).await?;
    let others: Vec<_> = others.values().cloned().collect();
    let seen = seen_ids(ctx, place, &others).await?;
    let mut out = Vec::new();
    for t in list {
        let id = id_of(t);
        let record = records.get(&id);
        let mut names: Vec<String> = record.map_or_else(Vec::new, |r| {
            r.tag_ids
                .iter()
                .filter_map(|tag| tags.get(tag).cloned())
                .collect()
        });
        names.sort_by(|a, b| madops_base::collate::locale_compare(a, b));
        let empty = Map::new();
        let fields = values_by_key(&defs, record.map_or(&empty, |r| &r.fields), &hidden);
        let links: Vec<Value> = linked.get(&id).map_or_else(Vec::new, |l| {
            l.iter()
                .filter(|l| seen.contains(&l.id))
                .map(|l| json!({ "kind": l.kind, "id": l.id }))
                .collect()
        });
        let message_ids: Vec<Value> = messages
            .iter()
            .filter(|m| text(m, "ticket_id").as_deref() == Some(id.as_str()))
            .map(|m| Value::String(id_of(m)))
            .collect();
        let mut o = Map::new();
        o.insert("id".into(), Value::String(id.clone()));
        o.insert("conversationId".into(), get(t, "conversation_id").clone());
        o.insert("contactId".into(), get(t, "contact_id").clone());
        let mail = opened_by.iter().find(|m| id_of(m) == id);
        o.insert(
            "subject".into(),
            mail.map_or_else(|| get(t, "subject").clone(), |m| json!(subject_of(Some(m)))),
        );
        o.insert("status".into(), get(t, "status").clone());
        o.insert("priority".into(), get(t, "priority").clone());
        o.insert("assigneeId".into(), get(t, "assignee_id").clone());
        o.insert("tags".into(), json!(names));
        o.insert("fields".into(), Value::Object(fields));
        o.insert("links".into(), Value::Array(links));
        o.insert("messageIds".into(), Value::Array(message_ids));
        o.insert("sla".into(), json!({ "response": target_state(t, "response", now), "resolution": target_state(t, "resolution", now) }));
        o.insert("createdAt".into(), iso_or_null(t, "created_at"));
        o.insert("solvedAt".into(), iso_or_null(t, "solved_at"));
        o.insert("deletedAt".into(), iso_or_null(t, "deleted_at"));
        out.push(Value::Object(o));
    }
    Ok(out)
}

pub async fn ticket_out(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    t: &TicketRow,
    now: i64,
) -> Result<Value, Error> {
    tickets_out(ctx, db, place, std::slice::from_ref(t), now)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::other("a Ticket read back empty"))
}

pub fn answers_tickets(kind: PrincipalKind, message: &Row) -> bool {
    !matches!(
        kind.as_str(),
        "live-ai-agent" | "workflow" | "workflow-ai-step" | "routine" | "system"
    ) && get(message, "bulk_job_id").is_null()
        && (!get(message, "template_id").is_null() || matches!(get(message, "purpose").as_str(), None | Some("informational:conversation" | "informational:utility")))
}

pub async fn ticket_answered(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    ticket: &TicketRow,
    at: &str,
) -> Result<(), Error> {
    if !get(ticket, "response_at").is_null() {
        return Ok(());
    }
    let id = id_of(ticket);
    lock_records(db, place, std::slice::from_ref(&id)).await?;
    let set: Map<String, Value> = [("responseAt".to_owned(), Value::String(at.to_owned()))]
        .into_iter()
        .collect();
    let after = write_ticket(
        db,
        place,
        &id,
        &set,
        None,
        None,
        madops_base::js::date_parse(at),
    )
    .await?;
    log_ticket(ctx, Some(ticket), &after, None);
    Ok(())
}

pub async fn ticket_on_inbound(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    conversation_id: &str,
    at: i64,
) -> Result<Option<TicketRow>, Error> {
    let Some(ticket) = latest_ticket_of(db, place, conversation_id).await? else {
        return Ok(None);
    };
    let status = s(&ticket, "status");
    if status == "open" {
        return Ok(Some(ticket));
    }
    let lately = |solved: i64| at - solved <= 7 * 86_400_000;
    if status == "closed" || (status == "solved" && !ms(&ticket, "solved_at").is_some_and(lately)) {
        return Ok(None);
    }
    let id = id_of(&ticket);
    lock_records(db, place, std::slice::from_ref(&id)).await?;
    let policy = policy_of(db, place).await?;
    let set = moved_to(policy.as_ref(), &ticket, "open", &s(&ticket, "priority"), at);
    let after = write_ticket(db, place, &id, &set, None, None, Some(at)).await?;
    log_ticket(ctx, Some(&ticket), &after, None);
    Ok(Some(after))
}

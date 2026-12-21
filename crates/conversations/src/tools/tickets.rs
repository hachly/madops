// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::json::{iso_ms, same_value};
use madops_base::record::access::require_staff;
use madops_base::record::attachments::automatic_label;
use madops_base::record::cursor::{list_key, read_cursor, write_cursor};
use madops_base::record::fields::{LoadFields, apply_values, hidden_keys, load_fields};
use madops_base::record::hooks::seen_ids;
use madops_base::record::kinds::kind_spec;
use madops_base::record::schemas::{json_param, list_param};
use madops_base::record::state::{Taken, find_records, lock_records, take_again, take_records};
use madops_base::record::util::{EXAMPLE_ID, acting_user, forbidden, plural};
use madops_base::record::{configuration, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::engine::{due_event, take_due};
use madops_base::shared::js::{is_space, slice, trim};
use madops_base::shared::wall_clock::is_named_time_zone;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::calls::call_tool;
use crate::deps::deps_of;
use crate::objects::{SLA_POLICY, change_object, log_object};
use crate::schemas::{business_hours, channel_kind, id, instant, priority, record_ref, sla_policy, sla_target, target_state as target_state_schema, ticket, ticket_status};
use crate::sla::always_open_value;
use crate::store::{TICKETS, everyone_sight_sql, sees_contact, visible_conversation, visible_sql};
use crate::tickets::{
    NewTicket, SLA_WARN_EVENT, SLA_WARN_TOOL, TICKET_COLUMNS, TICKET_KIND, TicketRow, due_dates, insert_ticket, log_ticket, open_ticket_of, paused_for, policy_of, target_state, ticket_out,
    ticket_row, tickets_out, write_ticket,
};
use crate::tools::channels::json_map;
use crate::util::{Row, arr, get, id_of, iso_at, jp, ms, num, one_of, p, pv, rows_of, s, str_of};

const ZONE_READ: &str = "settings.get";
const MAX_TICKETS: f64 = 200.0;

async fn visible_ticket(ctx: &Ctx, id: &str, lock: bool) -> Result<TicketRow, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = ticket_row(db, &place, id, lock).await?;
    let Some(row) = row.filter(|r| get(r, "deleted_at").is_null()) else { return Err(not_found().into()) };
    if !sees_contact(ctx, db, &place, &s(&row, "contact_id")).await? {
        return Err(not_found().into());
    }
    Ok(row)
}

fn default_policy() -> Map<String, Value> {
    json_map(json!({
        "conversation_response_minutes": null,
        "tickets": [],
        "hours": always_open_value(),
        "warn_minutes": 15,
        "conversation_due_soon_minutes": null,
        "conversation_channel_minutes": {},
        "count_automation": false,
        "count_ai": true,
    }))
}

fn or_value(row: &Row, key: &str, or: Value) -> Value {
    match row.get(key) {
        None | Some(Value::Null) => or,
        Some(v) => v.clone(),
    }
}

fn policy_out(row: &Row) -> Value {
    json!({
        "conversationResponseMinutes": or_value(row, "conversation_response_minutes", Value::Null),
        "conversationDueSoonMinutes": or_value(row, "conversation_due_soon_minutes", Value::Null),
        "conversationChannelMinutes": or_value(row, "conversation_channel_minutes", json!({})),
        "countAutomation": or_value(row, "count_automation", json!(false)),
        "countAi": or_value(row, "count_ai", json!(true)),
        "tickets": or_value(row, "tickets", json!([])),
        "hours": or_value(row, "hours", always_open_value()),
        "warnMinutes": z::number_value(crate::util::num_of(&or_value(row, "warn_minutes", json!(15)))),
    })
}

pub fn subject_from(body: Option<&str>) -> String {
    let mut collapsed = String::new();
    let mut in_space = false;
    for c in body.unwrap_or("").chars() {
        if is_space(c) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(c);
            in_space = false;
        }
    }
    let text = trim(&collapsed);
    if text.is_empty() { "Ticket".to_owned() } else { slice(text, 0, Some(200)) }
}

fn js_round(n: f64) -> f64 {
    let floor = n.floor();
    if n - floor >= 0.5 { floor + 1.0 } else { floor }
}

fn given(input: &Value, key: &str) -> Option<String> {
    input.get(key).and_then(Value::as_str).map(str::to_owned)
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let links: Vec<Value> = input.get("links").and_then(Value::as_array).cloned().unwrap_or_default();
    let link_ids: Vec<String> = links.iter().map(|l| l.get("id").map(str_of).unwrap_or_default()).collect();
    let conversation_id = given(&input, "conversationId").unwrap_or_default();
    let (ctx_ref, place_ref, id_ref, links_ref) = (&ctx, &place, conversation_id.as_str(), &link_ids);
    let conversation = take_again(
        db,
        "This conversation's Contact is being merged. Open the Ticket again.",
        || async move {
            let contact_id = s(&visible_conversation(ctx_ref, db, place_ref, id_ref, false, false).await?, "contact_id");
            let mut ids = vec![contact_id.clone()];
            ids.extend(links_ref.iter().cloned());
            take_records(db, place_ref, &ids, links_ref).await?;
            if s(&visible_conversation(ctx_ref, db, place_ref, id_ref, false, false).await?, "contact_id") != contact_id {
                return Ok(Taken::MovedSince);
            }
            let locked = visible_conversation(ctx_ref, db, place_ref, id_ref, true, false).await?;
            Ok(if s(&locked, "contact_id") == contact_id { Taken::Done(locked) } else { Taken::MovedSince })
        },
        None,
    )
    .await?;
    if let Some(open) = open_ticket_of(db, &place, &id_of(&conversation)).await? {
        return Ok(kept(&ctx, ticket_out(&ctx, db, &place, &open, deps.now()).await?));
    }
    let assignee = given(&input, "assigneeId");
    if let Some(assignee) = &assignee {
        require_staff(db, &place, assignee, "assigneeId").await?;
    }
    let mut labels = Vec::new();
    if !links.is_empty() {
        let found = find_records(db, &place, &link_ids, false).await?;
        let records: Vec<_> = found.values().cloned().collect();
        let seen = seen_ids(&ctx, &place, &records).await?;
        for (i, link) in links.iter().enumerate() {
            let kind = link.get("kind").map(str_of).unwrap_or_default();
            let link_id = link.get("id").map(str_of).unwrap_or_default();
            let record = found.get(&link_id);
            if !record.is_some_and(|r| r.kind == kind && r.deleted_at.is_none() && seen.contains(&r.id)) {
                return Err(invalid(&format!("links.{i}"), format!("There is no {kind} {link_id} you can see here.")).into());
            }
            let Some(label) = automatic_label(db, &place, TICKET_KIND, &kind).await? else {
                return Err(invalid(
                    &format!("links.{i}"),
                    format!("Tickets have no automatic link label for {}; make one in link labels, or link the Ticket after it opens.", kind_spec(&kind).words),
                )
                .into());
            };
            labels.push(label);
        }
    }
    let contact_id = s(&conversation, "contact_id");
    let mut params: Vec<Param> = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&conversation))];
    let everyone = everyone_sight_sql(&ctx, &place, &mut params).await?;
    let last = one_of(
        db,
        &format!(
            "SELECT m.body FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.direction = 'inbound' AND m.deleted_at IS NULL AND {everyone} ORDER BY m.at DESC LIMIT 1"
        ),
        &params,
    )
    .await?;
    let priority = given(&input, "priority").unwrap_or_else(|| "normal".to_owned());
    let subject = subject_from(last.as_ref().and_then(|l| get(l, "body").as_str()));
    let conversation_key = id_of(&conversation);
    let row = insert_ticket(
        db,
        &place,
        NewTicket { conversation_id: &conversation_key, contact_id: &contact_id, subject: &subject, priority: &priority, assignee_id: assignee.as_deref(), opened_at: deps.now() },
    )
    .await?;
    let ticket_id = id_of(&row);
    log_ticket(&ctx, None, &row, None);
    for (i, link) in links.iter().enumerate() {
        let Some(label) = labels.get(i) else { continue };
        let link_id = link.get("id").map(str_of).unwrap_or_default();
        let (from, to) = if label.first_is_from { (ticket_id.clone(), link_id) } else { (link_id, ticket_id.clone()) };
        let linked = call_tool(&ctx, "records.links.add", json!({ "fromId": from, "toId": to, "labelId": label.id }), Some(&format!("link-{i}"))).await?;
        if let CallResult::Err(error) = linked {
            if error.code == ErrorCode::Forbidden {
                return Err(forbidden(error.message, None).into());
            }
            return Err(invalid(&format!("links.{i}"), error.message).into());
        }
    }
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(TICKET_KIND.to_owned()),
        record_id: Some(ticket_id.clone()),
        ..BusinessEventInput::new(
            "tickets.opened",
            json_map(json!({
                "ticketId": ticket_id,
                "conversationId": conversation_key,
                "contactId": contact_id,
                "priority": priority,
                "notify": assignee.map_or_else(Vec::new, |a| vec![a]),
            })),
        )
    });
    ticket_out(&ctx, db, &place, &row, deps.now()).await
}

async fn get_ticket(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let row = visible_ticket(&ctx, &given(&input, "id").unwrap_or_default(), false).await?;
    ticket_out(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?, &row, deps.now()).await
}

fn ticket_events(ctx: &Ctx, before: &TicketRow, after: &TicketRow) {
    let facts = |from: Value| {
        json_map(json!({
            "ticketId": id_of(after),
            "conversationId": s(after, "conversation_id"),
            "contactId": s(after, "contact_id"),
            "status": s(after, "status"),
            "priority": s(after, "priority"),
            "assigneeId": get(after, "assignee_id"),
            "from": from,
        }))
    };
    let event = |kind: &str, data: Map<String, Value>| BusinessEventInput { record_kind: Some(TICKET_KIND.to_owned()), record_id: Some(id_of(after)), ..BusinessEventInput::new(kind, data) };
    if s(before, "status") != s(after, "status") {
        ctx.activity.event(event("tickets.status-changed", facts(get(before, "status").clone())));
    }
    if s(before, "priority") != s(after, "priority") {
        ctx.activity.event(event("tickets.priority-changed", facts(get(before, "priority").clone())));
    }
    if get(before, "assignee_id") != get(after, "assignee_id") && !get(after, "assignee_id").is_null() {
        ctx.activity.event(event("tickets.assigned", facts(get(before, "assignee_id").clone())));
    }
}

#[allow(clippy::too_many_lines)]
async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = given(&input, "id").unwrap_or_default();
    lock_records(db, &place, std::slice::from_ref(&id)).await?;
    let row = visible_ticket(&ctx, &id, true).await?;
    let now = deps.now();
    let policy = policy_of(db, &place).await?;
    let mut set = Map::new();
    if let Some(subject) = input.get("subject").and_then(Value::as_str) {
        let subject = trim(subject);
        if subject.is_empty() {
            return Err(invalid("subject", "The subject needs text; it cannot be empty or only spaces.").into());
        }
        if get(&row, "subject").as_str() != Some(subject) {
            set.insert("subject".into(), json!(subject));
        }
    }
    let mut fields: Option<(Value, Value)> = None;
    if let Some(Value::Object(given_fields)) = input.get("fields").filter(|f| f.as_object().is_some_and(|o| !o.is_empty())) {
        let found = find_records(db, &place, std::slice::from_ref(&id_of(&row)), false).await?;
        let stored = found.get(&id_of(&row)).map(|r| r.fields.clone()).unwrap_or_default();
        let defs = load_fields(db, &place, Some(TICKET_KIND), LoadFields::default()).await?;
        let next = apply_values(&defs, &stored, given_fields, &hidden_keys(&defs, &ctx.visibility), "fields")?;
        let (stored, next) = (Value::Object(stored), Value::Object(next));
        if !same_value(&next, &stored) {
            fields = Some((stored, next));
        }
    }
    let row_priority = s(&row, "priority");
    let created = ms(&row, "created_at").unwrap_or(0);
    if let Some(next_priority) = given(&input, "priority").filter(|p| *p != row_priority) {
        set.insert("priority".into(), json!(next_priority));
        let (response_due, resolution_due) = due_dates(policy.as_ref(), &next_priority, created, 0.0);
        let kept_or = |at: &str, due: &str, computed: Option<String>| if get(&row, at).is_null() { json!(computed) } else { json!(iso_at(&row, due)) };
        set.insert("responseDueAt".into(), kept_or("response_at", "response_due_at", response_due));
        set.insert("resolutionDueAt".into(), kept_or("resolution_at", "resolution_due_at", resolution_due));
    }
    if let Some(assignee) = input.get("assigneeId") {
        if assignee != get(&row, "assignee_id") {
            if let Some(user) = assignee.as_str() {
                require_staff(db, &place, user, "assigneeId").await?;
            }
            set.insert("assigneeId".into(), assignee.clone());
        }
    }
    let row_status = s(&row, "status");
    if let Some(status) = given(&input, "status").filter(|st| *st != row_status) {
        set.insert("status".into(), json!(status));
        if status == "waiting" {
            set.insert("waitingSince".into(), json!(iso_ms(now)));
        }
        if let (true, Some(since), Some(policy)) = (row_status == "waiting", ms(&row, "waiting_since"), policy.as_ref()) {
            let paused = paused_for(Some(policy), since, now);
            let priority = set.get("priority").map_or_else(|| row_priority.clone(), str_of);
            let (response_due, resolution_due) = due_dates(Some(policy), &priority, created, paused as f64);
            if get(&row, "response_at").is_null() {
                set.insert("responseDueAt".into(), json!(response_due));
            }
            if get(&row, "resolution_at").is_null() {
                set.insert("resolutionDueAt".into(), json!(resolution_due));
            }
            set.insert("waitingSince".into(), Value::Null);
        }
        if status == "solved" || status == "closed" {
            if get(&row, "resolution_at").is_null() {
                set.insert("resolutionAt".into(), json!(iso_ms(now)));
            }
            if status == "solved" {
                set.insert("solvedAt".into(), json!(iso_ms(now)));
            }
        }
        if status == "open" && (row_status == "solved" || row_status == "closed") {
            set.insert("solvedAt".into(), Value::Null);
            set.insert("resolutionAt".into(), Value::Null);
        }
    }
    if set.is_empty() && fields.is_none() {
        return Ok(kept(&ctx, ticket_out(&ctx, db, &place, &row, deps.now()).await?));
    }
    let after_fields = fields.as_ref().and_then(|(_, after)| after.as_object());
    let after = write_ticket(db, &place, &id_of(&row), &set, None, after_fields, Some(deps.now())).await?;
    log_ticket(&ctx, Some(&row), &after, fields.as_ref().map(|(b, a)| (b, a)));
    ticket_events(&ctx, &row, &after);
    let notify = if set.get("assigneeId").is_some_and(madops_base::js::truthy) && !get(&after, "assignee_id").is_null() { vec![get(&after, "assignee_id").clone()] } else { Vec::new() };
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(TICKET_KIND.to_owned()),
        record_id: Some(id_of(&row)),
        ..BusinessEventInput::new(
            "tickets.updated",
            json_map(json!({
                "ticketId": id_of(&row),
                "from": { "status": get(&row, "status"), "priority": get(&row, "priority"), "assigneeId": get(&row, "assignee_id") },
                "to": { "status": get(&after, "status"), "priority": get(&after, "priority"), "assigneeId": get(&after, "assignee_id") },
                "notify": notify,
            })),
        )
    });
    ticket_out(&ctx, db, &place, &after, deps.now()).await
}

async fn sla_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = one_of(
        db,
        "SELECT * FROM sla_policies WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    let mut policy = policy_out(row.as_ref().unwrap_or(&default_policy()));
    if row.as_ref().is_none_or(|r| get(r, "hours").is_null()) {
        let zone = call_tool(&ctx, ZONE_READ, json!({ "key": "general.time-zone" }), None).await?;
        let value = match &zone {
            CallResult::Ok { data, .. } => data.get("value").cloned(),
            CallResult::Err(_) => None,
        };
        if let Some(Value::String(value)) = value.filter(|v| v.as_str().is_some_and(is_named_time_zone)) {
            if let Some(Value::Object(hours)) = policy.get_mut("hours") {
                hours.insert("timeZone".into(), json!(value));
            }
        }
    }
    Ok(policy)
}

fn current_or<'a>(current: Option<&'a Row>, key: &str) -> Option<&'a Value> {
    current.and_then(|c| c.get(key)).filter(|v| !v.is_null())
}

#[allow(clippy::too_many_lines)]
async fn sla_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let targets: Vec<Value> = input.get("tickets").and_then(Value::as_array).cloned().unwrap_or_default();
    for (i, t) in targets.iter().enumerate() {
        let response = num_in(t, "responseMinutes");
        if let Some(resolution) = t.get("resolutionMinutes").and_then(Value::as_f64) {
            if resolution < response {
                return Err(invalid(
                    &format!("tickets.{i}.resolutionMinutes"),
                    format!(
                        "Resolution cannot be due before the response: {} minutes is shorter than the {}-minute response target.",
                        madops_base::json::js_number(resolution),
                        madops_base::json::js_number(response)
                    ),
                )
                .into());
            }
        }
    }
    let priorities: Vec<String> = targets.iter().map(|t| t.get("priority").map(str_of).unwrap_or_default()).collect();
    if crate::util::unique(priorities.clone()).len() != priorities.len() {
        return Err(invalid("tickets", "Give each priority one target.").into());
    }
    let existing = one_of(
        db,
        "SELECT * FROM sla_policies WHERE sub_account_id = $1 AND account_id = $2 FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    let current = existing.as_ref().filter(|e| get(e, "deleted_at").is_null());
    let pick = |given: &str, column: &str, or: Value| -> Value {
        match input.get(given) {
            Some(v) => v.clone(),
            None => current_or(current, column).cloned().unwrap_or(or),
        }
    };
    let mut next = Map::new();
    next.insert("conversation_response_minutes".into(), pick("conversationResponseMinutes", "conversation_response_minutes", Value::Null));
    next.insert("tickets".into(), pick("tickets", "tickets", json!([])));
    next.insert("hours".into(), pick("hours", "hours", always_open_value()));
    next.insert("warn_minutes".into(), pick("warnMinutes", "warn_minutes", json!(15)));
    next.insert("conversation_due_soon_minutes".into(), pick("conversationDueSoonMinutes", "conversation_due_soon_minutes", Value::Null));
    next.insert("conversation_channel_minutes".into(), pick("conversationChannelMinutes", "conversation_channel_minutes", json!({})));
    next.insert("count_automation".into(), pick("countAutomation", "count_automation", json!(false)));
    next.insert("count_ai".into(), pick("countAi", "count_ai", json!(true)));
    next.insert("deleted_at".into(), Value::Null);
    if let Some(due_soon) = next.get("conversation_due_soon_minutes").and_then(Value::as_f64) {
        let mut overdue: Vec<f64> = Vec::new();
        if let Some(m) = next.get("conversation_response_minutes").and_then(Value::as_f64) {
            overdue.push(m);
        }
        if let Some(Value::Object(channels)) = next.get("conversation_channel_minutes") {
            overdue.extend(channels.values().filter_map(Value::as_f64));
        }
        if overdue.iter().any(|m| due_soon >= *m) {
            let listed: Vec<String> = overdue.iter().map(|m| madops_base::json::js_number(*m)).collect();
            return Err(invalid(
                "conversationDueSoonMinutes",
                format!("Due soon ({} minutes) must come before every overdue target ({} minutes).", madops_base::json::js_number(due_soon), listed.join(", ")),
            )
            .into());
        }
    }
    let shown = policy_out(current.unwrap_or(&default_policy()));
    if same_value(&shown, &policy_out(&next)) {
        return Ok(kept(&ctx, shown));
    }
    let after = match &existing {
        None => {
            let field = |k: &str| next.get(k).cloned().unwrap_or(Value::Null);
            let made = one_of(
                db,
                "INSERT INTO sla_policies (sub_account_id, account_id, id, conversation_response_minutes, tickets, hours, warn_minutes, conversation_due_soon_minutes, conversation_channel_minutes, count_automation, count_ai)
           VALUES ($1, $2, $3, $4, $5::jsonb, $6::jsonb, $7, $8, $9::jsonb, $10, $11) RETURNING *",
                &[
                    p(place.sub_account_id.as_str()),
                    p(place.account_id.as_str()),
                    p(madops_base::ids::new_id()),
                    pv(&field("conversation_response_minutes")),
                    jp(&field("tickets")),
                    jp(&field("hours")),
                    pv(&field("warn_minutes")),
                    pv(&field("conversation_due_soon_minutes")),
                    jp(&field("conversation_channel_minutes")),
                    pv(&field("count_automation")),
                    pv(&field("count_ai")),
                ],
            )
            .await?
            .ok_or_else(|| Error::other("a new SLA policy came back empty"))?;
            log_object(&ctx, &SLA_POLICY, None, &made);
            made
        }
        Some(existing) => change_object(&ctx, db, &place, &SLA_POLICY, existing, &next).await?,
    };
    Ok(policy_out(&after))
}

fn num_in(value: &Value, key: &str) -> f64 {
    value.get(key).map_or(0.0, crate::util::num_of)
}

async fn sla_report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows_of(
        db,
        "SELECT t.id FROM tickets t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
         WHERE t.sub_account_id = $1 AND t.account_id = $2 AND r.deleted_at IS NULL AND ($3::timestamptz IS NULL OR t.created_at >= $3) AND ($4::timestamptz IS NULL OR t.created_at <= $4)
         ORDER BY t.created_at, t.id LIMIT 5000",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(given(&input, "from")), p(given(&input, "to"))],
    )
    .await?;
    let now = deps.now();
    let mut out: Vec<Value> = Vec::new();
    for found in &found {
        let Some(t) = ticket_row(db, &place, &id_of(found), false).await? else { continue };
        if !sees_contact(&ctx, db, &place, &s(&t, "contact_id")).await? {
            continue;
        }
        for which in ["response", "resolution"] {
            let state = target_state(&t, which, now);
            if state.get("state").and_then(Value::as_str) != Some("none") {
                out.push(json!({
                    "ticketId": id_of(&t),
                    "conversationId": s(&t, "conversation_id"),
                    "target": which,
                    "state": state.get("state"),
                    "dueAt": state.get("dueAt"),
                    "at": state.get("at"),
                }));
            }
        }
    }
    let count = |state: &str| out.iter().filter(|r| r.get("state").and_then(Value::as_str) == Some(state)).count();
    Ok(json!({ "met": count("met"), "breached": count("breached"), "rows": out }))
}

async fn sla_warn(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = || kept(&ctx, json!({ "ticketId": null, "warned": [] }));
    if !take_due(db, &given(&input, "eventId").unwrap_or_default()).await? {
        return Ok(none());
    }
    let id = if input.get("recordKind").and_then(Value::as_str) == Some(TICKET_KIND) { given(&input, "recordId") } else { None };
    let which = match input.get("data").and_then(|d| d.get("target")).and_then(Value::as_str) {
        Some("resolution") => Some("resolution"),
        Some("response") => Some("response"),
        _ => None,
    };
    let (Some(id), Some(which)) = (id, which) else { return Ok(none()) };
    let row = ticket_row(db, &place, &id, true).await?;
    let Some(row) = row.filter(|r| get(r, "deleted_at").is_null() && s(r, "status") == "open" && !get(r, "assignee_id").is_null()) else {
        return Ok(none());
    };
    let (due, met) = if which == "response" { (ms(&row, "response_due_at"), get(&row, "response_at")) } else { (ms(&row, "resolution_due_at"), get(&row, "resolution_at")) };
    let given_due = input.get("data").and_then(|d| d.get("dueAt"));
    let Some(due) = due.filter(|d| met.is_null() && given_due.and_then(Value::as_str) == Some(iso_ms(*d).as_str()) && *d > deps.now()) else {
        return Ok(none());
    };
    let minutes = js_round((due - deps.now()) as f64 / 60_000.0).max(1.0) as i64;
    let title = format!("\"{}\" misses its {which} target in {}", s(&row, "subject"), plural(minutes, "minute"));
    let assignee = s(&row, "assignee_id");
    ctx.activity.event(BusinessEventInput {
        record_kind: Some(TICKET_KIND.to_owned()),
        record_id: Some(id_of(&row)),
        ..BusinessEventInput::new(
            "tickets.sla-warning",
            json_map(json!({
                "ticketId": id_of(&row),
                "conversationId": s(&row, "conversation_id"),
                "target": which,
                "dueAt": iso_ms(due),
                "notify": { "userIds": [assignee], "kind": "record.changed", "title": title, "recordId": id_of(&row) },
            })),
        )
    });
    Ok(json!({ "ticketId": id_of(&row), "warned": [assignee] }))
}

fn state_sql(due: &str, at: &str, now: &str) -> String {
    format!(
        "CASE WHEN {at} IS NOT NULL THEN CASE WHEN {due} IS NOT NULL AND {at} > {due} THEN 'breached' ELSE 'met' END
    WHEN {due} IS NULL THEN 'none' WHEN {due} < {now} THEN 'breached' WHEN t.status = 'waiting' THEN 'paused' ELSE 'running' END"
    )
}

fn ticket_filter() -> z::Schema {
    z::object([
        ("status", list_param(ticket_status()).optional()),
        ("priority", list_param(priority()).optional()),
        ("assignee", z::union(vec![z::literal("me"), z::literal("nobody"), id()]).optional()),
        ("sla", list_param(target_state_schema()).optional()),
        ("contactId", id().optional()),
        ("recordId", id().optional()),
        ("tags", list_param(z::string().trim().min(1.0)).optional()),
    ])
}

struct Params(Vec<Param>);

impl Params {
    fn add(&mut self, value: Param) -> String {
        self.0.push(value);
        format!("${}", self.0.len())
    }
}

#[allow(clippy::too_many_lines)]
async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let filter = input.get("filter").cloned().unwrap_or_else(|| json!({}));
    let sort = given(&input, "sort").unwrap_or_else(|| "newest".to_owned());
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as i64);
    let key = list_key(&json!({ "filter": filter, "sort": sort }));
    let offset = match given(&input, "cursor") {
        None => 0,
        Some(cursor) => read_cursor(&cursor, &key)?,
    };
    let mut params = Params(vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str())]);
    let mut where_ = vec!["t.sub_account_id = $1".to_owned(), "t.account_id = $2".to_owned(), "r.deleted_at IS NULL".to_owned()];
    let visible = visible_sql("t.contact_id", &ctx.visibility, &mut params.0);
    where_.push(visible);
    let list_of = |k: &str| filter.get(k).map(crate::util::strings);
    let status = list_of("status").unwrap_or_else(|| vec!["open".to_owned(), "waiting".to_owned()]);
    let status_param = params.add(arr(&status));
    where_.push(format!("t.status = ANY ({status_param}::text[])"));
    if let Some(priorities) = list_of("priority") {
        let at = params.add(arr(&priorities));
        where_.push(format!("t.priority = ANY ({at}::text[])"));
    }
    match filter.get("assignee").and_then(Value::as_str) {
        Some("nobody") => where_.push("t.assignee_id IS NULL".to_owned()),
        Some("me") => match acting_user(&ctx.tenant) {
            None => where_.push("FALSE".to_owned()),
            Some(me) => {
                let at = params.add(p(me));
                where_.push(format!("t.assignee_id = {at}"));
            }
        },
        Some(user) => {
            let at = params.add(p(user));
            where_.push(format!("t.assignee_id = {at}"));
        }
        None => {}
    }
    if let Some(contact) = filter.get("contactId").and_then(Value::as_str).filter(|c| !c.is_empty()) {
        let at = params.add(p(contact));
        where_.push(format!("t.contact_id = {at}"));
    }
    if let Some(record) = filter.get("recordId").and_then(Value::as_str).filter(|c| !c.is_empty()) {
        let other = params.add(p(record));
        where_.push(format!(
            "EXISTS (SELECT 1 FROM record_links l JOIN records o ON o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id AND o.id = {other} AND o.deleted_at IS NULL
          WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND ((l.from_id = t.id AND l.to_id = {other}) OR (l.to_id = t.id AND l.from_id = {other})))"
        ));
    }
    for tag in list_of("tags").unwrap_or_default() {
        let at = params.add(p(tag));
        where_.push(format!(
            "EXISTS (SELECT 1 FROM record_tags rt JOIN tags tg ON tg.sub_account_id = rt.sub_account_id AND tg.account_id = rt.account_id AND tg.id = rt.tag_id AND tg.deleted_at IS NULL
          WHERE rt.sub_account_id = $1 AND rt.account_id = $2 AND rt.record_id = t.id AND lower(tg.name) = lower({at}))"
        ));
    }
    let mut now: Option<String> = None;
    let mut at = |params: &mut Params| -> String {
        if now.is_none() {
            now = Some(format!("{}::timestamptz", params.add(p(iso_ms(deps.now())))));
        }
        now.clone().unwrap_or_default()
    };
    if let Some(states) = list_of("sla") {
        let states = params.add(arr(&states));
        let response = state_sql("t.response_due_at", "t.response_at", &at(&mut params));
        let resolution = state_sql("t.resolution_due_at", "t.resolution_at", &at(&mut params));
        where_.push(format!("(({response}) = ANY ({states}::text[]) OR ({resolution}) = ANY ({states}::text[]))"));
    }
    let order = match sort.as_str() {
        "oldest" => "t.created_at, t.id".to_owned(),
        "next-due" => {
            let response = state_sql("t.response_due_at", "t.response_at", &at(&mut params));
            let resolution = state_sql("t.resolution_due_at", "t.resolution_at", &at(&mut params));
            format!(
                "LEAST(CASE WHEN ({response}) = 'running' THEN t.response_due_at END, CASE WHEN ({resolution}) = 'running' THEN t.resolution_due_at END) ASC NULLS LAST, t.created_at, t.id"
            )
        }
        _ => "t.created_at DESC, t.id DESC".to_owned(),
    };
    let where_sql = where_.join(" AND ");
    let found = rows_of(
        db,
        &format!(
            "SELECT {TICKET_COLUMNS}, count(*) OVER () AS total
           FROM tickets t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id
          WHERE {where_sql}
          ORDER BY {order} LIMIT {limit} OFFSET {offset}"
        ),
        &params.0,
    )
    .await?;
    let mut count = found.first().map_or(0.0, |f| num(f, "total"));
    if found.is_empty() && offset > 0 {
        let counted = one_of(
            db,
            &format!("SELECT count(*) AS n FROM tickets t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id WHERE {where_sql}"),
            &params.0,
        )
        .await?;
        count = counted.as_ref().map_or(0.0, |c| num(c, "n"));
    }
    let shown = found.len() as i64;
    let cursor = if shown > 0 && ((offset + shown) as f64) < count { Value::String(write_cursor(offset + shown, &key)) } else { Value::Null };
    Ok(json!({
        "tickets": tickets_out(&ctx, db, &place, &found, deps.now()).await?,
        "count": z::number_value(count),
        "cursor": cursor,
    }))
}

fn tickets_permission(action: RoleAction) -> Permission {
    Permission { module: TICKETS, action }
}

#[allow(clippy::too_many_lines)]
pub fn tools() -> Vec<Tool> {
    let report_row = z::object([
        ("ticketId", id().nullable()),
        ("conversationId", id()),
        ("target", z::enumeration(&["response", "resolution"])),
        ("state", z::enumeration(&["none", "running", "paused", "met", "breached"])),
        ("dueAt", instant().nullable()),
        ("at", instant().nullable()),
    ]);
    vec![
        record_tool(Tool {
            name: "tickets.create",
            title: "Open a Ticket",
            description: "Opens a Ticket from a conversation on any Channel: open, normal priority unless given, linked to the Contact and optionally to Companies or Opportunities. Replies stay in the conversation and show on the Ticket. A conversation holds one open Ticket at a time: asked again while one is open, it answers that Ticket and changes nothing.",
            input: z::object([("conversationId", id()), ("priority", priority().optional()), ("assigneeId", id().optional()), ("links", z::array(record_ref()).max(20.0).optional())]),
            output: ticket(),
            tables: vec!["records", "record_state", "tickets", "messages"],
            action_class: ActionClass::Reversible,
            permission: tickets_permission(RoleAction::Create),
            examples: vec![json!({ "conversationId": EXAMPLE_ID }), json!({ "conversationId": EXAMPLE_ID, "priority": "high" })],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "tickets.get",
            title: "Read a Ticket",
            description: "A Ticket's subject, status, priority, assignee, tags, custom-field values, the Records it is linked to, the conversation's messages since it opened, and its SLA timers.",
            input: z::object([("id", id())]),
            output: ticket(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: tickets_permission(RoleAction::View),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get_ticket),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "tickets.update",
            title: "Change a Ticket",
            description: "Changes a Ticket's status (open, waiting on the Contact, solved or closed), priority, assignee, subject, or its values for custom fields made for Tickets (by key; null clears one). Waiting pauses its timers. A closed Ticket can be changed like any other. A reply from the Contact within 7 days of solving reopens it.",
            input: z::object([
                ("id", id()),
                ("status", ticket_status().optional()),
                ("priority", priority().optional()),
                ("assigneeId", id().nullable().optional()),
                ("subject", z::string().max(500.0).optional()),
                ("fields", z::record(z::string(), z::unknown()).optional()),
            ]),
            output: ticket(),
            tables: vec!["records", "record_state", "tickets"],
            action_class: ActionClass::Reversible,
            permission: tickets_permission(RoleAction::Edit),
            examples: vec![json!({ "id": EXAMPLE_ID, "status": "solved" }), json!({ "id": EXAMPLE_ID, "priority": "high" }), json!({ "id": EXAMPLE_ID, "subject": "Broken blender" })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "tickets.list",
            title: "Ticket queue",
            description: "The Sub-account's Tickets as one queue, newest first unless sorted oldest or by next due (the soonest running SLA target first). Filters combine: status (open and waiting unless given), priority, assignee (me, nobody or a User), SLA state, the Contact, a linked Record (a Company or an Opportunity) and tags (every one given). Only Tickets whose Contact the caller sees, never one in the trash; count is every match. At most 200 a page.",
            input: z::object([
                ("filter", json_param(ticket_filter()).optional()),
                ("sort", z::enumeration(&["newest", "oldest", "next-due"]).optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1.0).max(MAX_TICKETS).optional()),
            ]),
            output: z::object([("tickets", z::array(ticket())), ("count", z::number().int().nonnegative()), ("cursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: tickets_permission(RoleAction::View),
            examples: vec![json!({}), json!({ "filter": { "status": ["open"], "assignee": "nobody" }, "sort": "next-due", "limit": 50 })],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sla-policies.get",
            title: "Read SLA targets",
            description: "The Sub-account's first-response target for conversations without a Ticket, the response and resolution targets for Tickets by priority (in business minutes of its business hours), and when the assignee is warned before a breach. With none set, no targets and always open; business hours never saved are always open in the Sub-account's own time zone.",
            input: z::object([]),
            output: sla_policy(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: tickets_permission(RoleAction::View),
            examples: vec![json!({})],
            includes: vec![ZONE_READ],
            handler: handler(sla_get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sla-policies.set",
            title: "Set SLA targets",
            description: "Sets the Sub-account's first-response target for conversations without a Ticket, and the response and resolution targets for Tickets by priority, in business minutes of its business hours, and when to warn the assignee before a breach.",
            input: z::object([
                ("conversationResponseMinutes", z::number().int().positive().nullable().optional()),
                ("conversationDueSoonMinutes", z::number().int().positive().nullable().optional()),
                ("conversationChannelMinutes", z::partial_record(channel_kind(), z::number().int().positive()).optional()),
                ("countAutomation", z::boolean().optional()),
                ("countAi", z::boolean().optional()),
                ("tickets", z::array(sla_target()).optional()),
                ("hours", business_hours().optional()),
                ("warnMinutes", z::number().int().positive().optional()),
            ]),
            output: sla_policy(),
            tables: vec!["sla_policies"],
            action_class: ActionClass::Reversible,
            permission: tickets_permission(RoleAction::ManageSettings),
            copy: configuration(),
            examples: vec![
                json!({ "conversationDueSoonMinutes": 10, "conversationResponseMinutes": 30, "conversationChannelMinutes": {}, "tickets": [{ "priority": "high", "responseMinutes": 60, "resolutionMinutes": 480 }] }),
                json!({
                    "conversationDueSoonMinutes": 15, "conversationResponseMinutes": 45, "conversationChannelMinutes": { "email": 120 },
                    "tickets": [{ "priority": "urgent", "responseMinutes": 15, "resolutionMinutes": 240 }, { "priority": "normal", "responseMinutes": 240, "resolutionMinutes": null }],
                }),
            ],
            handler: handler(sla_set),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sla.report",
            title: "SLA report",
            description: "Every response and resolution target of the Tickets the caller may see, opened in the period, with its state, and how many were met and breached.",
            input: z::object([("from", instant().optional()), ("to", instant().optional())]),
            output: z::object([("met", z::number().int().nonnegative()), ("breached", z::number().int().nonnegative()), ("rows", z::array(report_row))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: tickets_permission(RoleAction::View),
            examples: vec![json!({})],
            handler: handler(sla_report),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: SLA_WARN_TOOL,
            title: "Warn that a Ticket is about to miss its SLA",
            description: "For the platform's timers only: some minutes before a Ticket's response or resolution target falls due (the SLA policy's warning), tells its assignee in a Notification, unless the target was met, paused or moved since.",
            input: due_event(),
            output: z::object([("ticketId", id().nullable()), ("warned", z::array(id()))]),
            tables: vec!["tickets"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A warning given stays given."),
            principals: vec![PrincipalKind::System],
            permission: tickets_permission(RoleAction::View),
            examples: vec![json!({
                "eventId": EXAMPLE_ID, "type": SLA_WARN_EVENT, "recordKind": TICKET_KIND, "recordId": EXAMPLE_ID,
                "data": { "ticketId": EXAMPLE_ID, "target": "response", "dueAt": "2027-01-18T09:20:00.000Z" }, "activityId": null, "occurredAt": "2027-01-18T09:15:00.000Z",
            })],
            handler: handler(sla_warn),
            ..Tool::default()
        }),
    ]
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, NeedsPerson};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::hide_secrets;
use madops_base::js::date_parse;
use madops_base::outbox::append_notices;
use madops_base::record::access::{contact_sight, may_do, require_staff, role_of};
use madops_base::record::attachments::{CreatedBy, OwnedFile, add_owned_file};
use madops_base::record::country::phone_country;
use madops_base::record::csv::{csv_bytes, header_csv};
use madops_base::record::exports::{ExportHolds, HeldKeys, holds_json};
use madops_base::record::schemas::json_param;
use madops_base::record::state::{SaveOptions, StateChange, find_records, lock_records, record_lines, save_states, state_of};
use madops_base::record::util::{EXAMPLE_ID, acting_user, contact_display_name};
use madops_base::record::{Place, TRASH_DAYS, db_of, invalid, not_found, place_of, place_zone, record_tool};
use madops_base::roles::rights::allows;
use madops_base::runtime::runtime::AGENT_BULK_LIMIT;
use madops_base::seams::live::CONVERSATION_READ;
use madops_base::seams::engine::{EventAt, ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::shared::hidden_addresses::hidden_addresses;
use madops_base::shared::js::{slice, to_lower};
use madops_base::shared::person_name::same_person;
use madops_base::shared::phone::normalise_phone;
use madops_base::shared::wall_clock::{add_days, start_of_day};
use madops_base::tenant::{INTERNAL_AGENTS, PrincipalKind};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolNeed, UndoRule, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::calls::{ADDRESSES, EMAIL_SENDER, SMS_ESTIMATE, call_tool, contacts_with, is_own_address};
use crate::deps::deps_of;
use crate::export_pdf::{ExportInput, ExportedConversation, export_pdf};
use crate::hears::who_is_asked;
use crate::filter::{filter_sql, inbox_totals, page_count};
use crate::history::has_entries;
use crate::objects::{CONVERSATION, change_object};
use crate::schemas::{channel_kind, conversation, conversation_filter, draft_addresses, entry_channel, id, instant, local_date};
use crate::search::{SEARCHED_SQL, message_candidates};
use crate::store::{MODULE, NOT_TYPED_KNOWN, conversation_out, conversations_out, everyone_sight_sql, message_sight_sql, messages_out, newest_holder, seen_contacts, synced_seen, unproven_chat, visible_conversation, visible_sql, words_seen};
use crate::tickets::defs_loader;
use crate::tools::messages::{answering_of, replies_of};
use crate::tools::views::views_for;
use crate::util::{Row, get, id_of, iso_at, ms, num, one_of, opt_str, p, parse_int, place_params, rows_of, s, str_of, text};
use crate::waiting::WAITING_SINCE_SQL;
use crate::widget::{spam_dnd, widget_of};

const MAX_PAGE: i64 = 100;
const AGENT_DELETE_LIMIT: f64 = 100.0;
pub const EXPORT_OWNER: &str = "conversation-export";

fn snooze_key(id: &str) -> String {
    format!("conversation-snooze:{id}")
}
const SNOOZE_EVENT: &str = "conversations.snooze-ended";
const SNOOZE_TOOL: &str = "conversations.snooze.end";

fn permission(action: RoleAction) -> Permission {
    Permission { module: MODULE, action }
}

pub async fn keep_snooze(db: &Db, row: &Row, now: i64) -> Result<(), Error> {
    let until = ms(row, "snoozed_until");
    let Some(at) = until.filter(|_| s(row, "status") == "snoozed") else {
        cancel_events(db, &snooze_key(&id_of(row))).await?;
        return Ok(());
    };
    let mut data = Map::new();
    data.insert("conversationId".into(), json!(id_of(row)));
    data.insert("until".into(), json!(iso_ms(at)));
    schedule_event(
        db,
        &ScheduledEventInput { data: Some(data), now: Some(now), tool: Some(SNOOZE_TOOL.to_owned()), ..ScheduledEventInput::new(snooze_key(&id_of(row)), SNOOZE_EVENT, EventAt::Ms(at)) },
    )
    .await
}

async fn many(ctx: &Ctx, db: &Db, place: &Place, ids: &[String], trash: bool) -> Result<Vec<Row>, Error> {
    let unique: BTreeSet<String> = ids.iter().cloned().collect();
    let mut by_id: std::collections::HashMap<String, Row> = std::collections::HashMap::new();
    for id in unique {
        let row = visible_conversation(ctx, db, place, &id, true, true).await?;
        by_id.insert(id_of(&row), row);
    }
    let ordered: Vec<Row> = ids.iter().filter_map(|id| by_id.get(id).cloned()).collect();
    if !trash {
        for (i, row) in ordered.iter().enumerate() {
            if !get(row, "deleted_at").is_null() {
                return Err(invalid(format!("ids.{i}"), "This conversation is in the trash; restore it first.").into());
            }
        }
    }
    Ok(ordered)
}

async fn set_read(ctx: &Ctx, db: &Db, place: &Place, ids: &[String], read: bool, now: i64) -> Result<(Vec<Row>, bool), Error> {
    let rows_in = many(ctx, db, place, ids, true).await?;
    let synced = synced_seen(ctx, db, place, &rows_in.iter().map(id_of).collect::<Vec<_>>()).await?;
    let mut out = Vec::new();
    let mut changes = 0;
    for row in rows_in {
        let unread = num(&row, "unread_count") + synced.get(&id_of(&row)).map_or(0.0, |s| s.unread as f64);
        if if read { unread == 0.0 } else { unread > 0.0 } {
            out.push(row);
            continue;
        }
        let mut set = Map::new();
        if read {
            set.insert("unread_count".into(), json!(0));
            set.insert("read_at".into(), json!(iso_ms(now)));
        } else {
            set.insert("unread_count".into(), json!(1));
        }
        out.push(change_object(ctx, db, place, &CONVERSATION, &row, &set).await?);
        changes += 1;
    }
    Ok((out, changes > 0))
}

fn ids_of(input: &Value) -> Vec<String> {
    input.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn id_in(input: &Value) -> String {
    input.get("id").and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(madops_base::js::truthy)
}

#[allow(clippy::too_many_lines)]
async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as i64);
    if limit > MAX_PAGE {
        return Err(invalid("limit", format!("A page holds at most {MAX_PAGE} conversations; ask for {MAX_PAGE} or fewer and follow the cursor.")).into());
    }
    let totals_only = input.get("totalsOnly") == Some(&Value::Bool(true));
    if totals_only
        && (input.get("filter").is_some_and(|f| !f.is_null())
            || truthy(input.get("viewId"))
            || truthy(input.get("trash"))
            || truthy(input.get("sort"))
            || input.get("cursor").is_some())
    {
        return Err(invalid("totalsOnly", "Ask for inbox totals without a filter, view, trash, sort or cursor.").into());
    }
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let mut filter = input.get("filter").cloned().unwrap_or_else(|| json!({}));
    if let Some(account) = filter.get("channelAccountId").filter(|v| !v.is_null()).cloned() {
        let found = one_of(
            db,
            "SELECT 1 FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::pv(&account)],
        )
        .await?;
        if found.is_none() {
            return Err(invalid("filter.channelAccountId", "That Channel account was not found in this Sub-account.").into());
        }
    }
    let whole = inbox_totals(db, &place, &ctx).await?;
    if totals_only {
        return Ok(json!({ "conversations": [], "count": z::number_value(whole.count), "unreadTotal": z::number_value(whole.unread), "views": [], "cursor": null }));
    }
    let views = views_for(&ctx, db, &place, &whole).await?;
    if let Some(view_id) = input.get("viewId").and_then(Value::as_str) {
        let Some(view) = views.iter().find(|v| v.get("id").and_then(Value::as_str) == Some(view_id)) else {
            return Err(not_found().into());
        };
        let mut merged = view.get("filter").and_then(Value::as_object).cloned().unwrap_or_default();
        if let Some(own) = filter.as_object() {
            for (k, v) in own {
                merged.insert(k.clone(), v.clone());
            }
        }
        filter = Value::Object(merged);
    }
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => Some(0),
        Some(cursor) => parse_int(cursor),
    };
    let Some(offset) = offset.filter(|o| *o >= 0) else {
        return Err(invalid("cursor", "This cursor is not valid; ask for the first page again.").into());
    };
    let mut params: Vec<Param> = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str())];
    if input.get("includeSpam") == Some(&Value::Bool(true)) {
        filter["includeSpam"] = json!(true);
    }
    let mut where_ = filter_sql(&filter, &ctx, &place, &mut params, trash).await?;
    if let Some(typed) = input.get("typedKnown").and_then(Value::as_bool) {
        where_ += &format!(" AND {}{NOT_TYPED_KNOWN}", if typed { "NOT " } else { "" });
    }
    if let Some(message) = input.get("withMessage").filter(|m| !m.is_null()) {
        params.push(crate::util::pv(message));
        let theirs = "AND EXISTS (SELECT 1 FROM channel_handles h WHERE h.sub_account_id = $1 AND h.account_id = $2 AND h.channel_account_id = w.channel_account_id
            AND h.handle = w.from_address AND h.contact_id = c.contact_id AND (h.verified OR NOT h.typed_known))";
        let theirs = if input.get("typedKnown") == Some(&Value::Bool(false)) { theirs } else { "" };
        where_ += &format!(" AND c.id = (SELECT w.conversation_id FROM messages w WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.id = ${}::uuid {theirs})", params.len());
    }
    let count_params = params.clone();
    let count_matches = || async {
        let row = one_of(db, &format!("SELECT count(*) AS total FROM conversations c WHERE {where_}"), &count_params).await?;
        Ok::<f64, Error>(row.map_or(0.0, |r| num(&r, "total")))
    };
    let me = acting_user(&ctx.tenant);
    let total = if trash { None } else { page_count(&whole, &filter) };
    let sort = input.get("sort").and_then(Value::as_str);
    let found: Vec<Row>;
    let count: f64;
    if sort == Some("waiting") || sort == Some("oldest") || me.is_none() {
        let mut order = "c.last_activity_at DESC, c.id DESC".to_owned();
        let mut own = String::new();
        if sort == Some("waiting") {
            order = format!("{} ASC NULLS LAST, {order}", *WAITING_SINCE_SQL);
        }
        if sort == Some("oldest") {
            let mut at = "c.last_activity_at".to_owned();
            if let Some(me) = &me {
                params.push(p(me.as_str()));
                own = format!(
                    "LEFT JOIN conversation_private_activity v ON v.sub_account_id = c.sub_account_id AND v.account_id = c.account_id AND v.conversation_id = c.id AND v.user_id = ${}",
                    params.len()
                );
                at = "greatest(c.last_activity_at, coalesce(v.at, c.last_activity_at))".to_owned();
            }
            order = format!("{at} ASC, c.id ASC");
        }
        let window = if total.is_none() { ", count(*) OVER () AS total" } else { "" };
        let page = rows_of(db, &format!("SELECT c.*{window} FROM conversations c {own} WHERE {where_} ORDER BY {order} LIMIT {limit} OFFSET {offset}"), &params).await?;
        count = match total {
            Some(total) => total,
            None => match page.first() {
                Some(first) => num(first, "total"),
                None if offset == 0 => 0.0,
                None => count_matches().await?,
            },
        };
        found = page;
    } else {
        params.push(p(me.clone()));
        let mine = format!("${}", params.len());
        let top = offset + limit;
        found = rows_of(
            db,
            &format!(
                "WITH shared AS (
             SELECT c.id, c.last_activity_at AS at FROM conversations c WHERE {where_} ORDER BY c.last_activity_at DESC, c.id DESC LIMIT {top}
           ), own AS (
             SELECT c.id, greatest(c.last_activity_at, v.at) AS at
             FROM (SELECT conversation_id, at FROM conversation_private_activity WHERE sub_account_id = $1 AND account_id = $2 AND user_id = {mine}
                   ORDER BY at DESC, conversation_id DESC) v
             CROSS JOIN LATERAL (SELECT c.id, c.last_activity_at FROM conversations c WHERE c.id = v.conversation_id AND {where_} LIMIT 1) c
             ORDER BY v.at DESC, v.conversation_id DESC LIMIT {top}
           ), page AS (
             SELECT id, max(at) AS at FROM (SELECT id, at FROM shared UNION ALL SELECT id, at FROM own) x GROUP BY id ORDER BY max(at) DESC, id DESC LIMIT {limit} OFFSET {offset}
           )
           SELECT c.* FROM page JOIN conversations c ON c.sub_account_id = $1 AND c.account_id = $2 AND c.id = page.id ORDER BY page.at DESC, c.id DESC"
            ),
            &params,
        )
        .await?;
        count = match total {
            Some(total) => total,
            None => count_matches().await?,
        };
    }
    let shown = found.len() as f64;
    let next = offset as f64 + shown;
    let mut out = json!({
        "conversations": conversations_out(&ctx, db, &place, &found).await?,
        "count": z::number_value(count),
        "unreadTotal": z::number_value(whole.unread),
        "views": views,
        "cursor": if next < count && shown > 0.0 { json!(madops_base::json::js_number(next)) } else { Value::Null },
    });
    if let Some(contact) = filter.get("contactId").and_then(Value::as_str).filter(|_| count == 0.0)
        && has_entries(&ctx, db, &place, contact).await?
    {
        out["imported"] = json!(true);
    }
    Ok(out)
}

async fn get_one(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_conversation(&ctx, db, &place, &id_in(&input), false, false).await?;
    let opening = input.get("markRead") != Some(&Value::Bool(false)) && get(&row, "deleted_at").is_null();
    let read = iso_ms(deps.now());
    let shown = if opening {
        let mut r = row.clone();
        r.insert("unread_count".into(), json!(0));
        r.insert("read_at".into(), json!(read));
        r
    } else {
        row.clone()
    };
    let mut out = conversation_out(&ctx, db, &place, &shown).await?;
    out["replies"] = json!(replies_of(&ctx, db, &place, &row, deps.now()).await?);
    let (answer_channel, senders, draft_addresses) = answering_of(&ctx, db, &place, &row, &out["draft"]).await?;
    out["answerChannel"] = json!(answer_channel);
    out["senders"] = json!(senders);
    out["draftAddresses"] = draft_addresses;
    out["typed"] = json!(newly_typed(&ctx, db, &place, &row).await?);
    if !unproven_chat(&row) && has_entries(&ctx, db, &place, &s(&row, "contact_id")).await? {
        out["imported"] = json!(true);
    }
    let unread_now = out.get("unreadCount").and_then(Value::as_f64) == Some(0.0);
    if !opening || (num(&row, "unread_count") == 0.0 && unread_now) {
        return Ok(out);
    }
    let (sub, account, conversation_id) = (place.sub_account_id.clone(), place.account_id.clone(), id_of(&row));
    let platform = deps.platform.clone();
    ctx.keep(Box::new(move |_kept: Db| {
        Box::pin(async move {
            platform
                .database
                .system(|db| async move {
                    db.execute(
                        "UPDATE conversations SET unread_count = 0, read_at = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                        &[p(sub.as_str()), p(account.as_str()), p(conversation_id.as_str()), p(read.as_str())],
                    )
                    .await?;
                    append_notices(&db, &account, Some(&sub), CONVERSATION_READ, &[conversation_id]).await
                })
                .await
        })
    }));
    Ok(out)
}

async fn newly_typed(ctx: &Ctx, db: &Db, place: &Place, conversation: &Row) -> Result<Vec<String>, Error> {
    let mut params = place_params(place);
    params.push(p(id_of(conversation)));
    let typed = one_of(
        db,
        "SELECT v.name, v.email, v.phone FROM messages m JOIN live_chat_visitors v ON v.sub_account_id = m.sub_account_id AND v.account_id = m.account_id AND v.channel_account_id = m.channel_account_id AND v.handle = m.from_address
          WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.channel = 'live-chat' AND m.direction = 'inbound' ORDER BY m.at DESC, m.id DESC LIMIT 1",
        &params,
    )
    .await?;
    let Some(typed) = typed.filter(|_| ctx.tenant.principal.kind != PrincipalKind::LiveAiAgent) else { return Ok(Vec::new()) };
    let CallResult::Ok { data: contact, .. } = call_tool(ctx, "contacts.get", json!({ "id": s(conversation, "contact_id") }), None).await? else { return Ok(Vec::new()) };
    let country = phone_country(db, place).await?;
    let held = |list: &str, value: Option<String>| contact[list].as_array().is_none_or(|all| all.iter().any(|v| v["value"].as_str() == value.as_deref()));
    let name = ["firstName", "lastName"].iter().filter_map(|key| contact[*key].as_str()).collect::<Vec<_>>().join(" ");
    Ok([
        text(&typed, "name").filter(|n| contact.get("firstName").is_some() && contact.get("lastName").is_some() && !same_person(&name, n)),
        text(&typed, "email").filter(|e| !held("emails", Some(to_lower(e)))),
        text(&typed, "phone").filter(|n| !held("phones", normalise_phone(n, Some(&country)))),
    ]
    .into_iter()
    .flatten()
    .collect())
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_conversation(&ctx, db, &place, &id_in(&input), true, false).await?;
    let mut set = Map::new();
    let status = input.get("status").and_then(Value::as_str);
    if let Some(status) = status {
        set.insert("status".into(), json!(status));
        set.insert("snoozed_until".into(), Value::Null);
        if s(&row, "status") == "spam" {
            set.insert("status_before_spam".into(), Value::Null);
        }
    }
    match input.get("snoozeUntil") {
        None => {}
        Some(Value::Null) => {
            set.insert("snoozed_until".into(), Value::Null);
            if s(&row, "status") == "snoozed" && status.is_none() {
                set.insert("status".into(), json!("open"));
            }
        }
        Some(until) => {
            let until_text = until.as_str().unwrap_or_default();
            if date_parse(until_text).is_none_or(|at| at <= deps.now()) {
                return Err(invalid("snoozeUntil", "A snooze must end in the future.").into());
            }
            set.insert("snoozed_until".into(), until.clone());
            set.insert("status".into(), json!("snoozed"));
        }
    }
    if let Some(starred) = input.get("starred").filter(|v| v.is_boolean()) {
        set.insert("starred".into(), starred.clone());
    }
    let same = set.iter().all(|(column, value)| {
        let now = get(&row, column);
        let wanted = match value {
            Value::Null => Value::Null,
            other if column == "snoozed_until" => date_parse(&str_of(other)).map_or(Value::Null, |at| json!(iso_ms(at))),
            other => other.clone(),
        };
        let now = if column == "snoozed_until" { ms(&row, column).map_or(Value::Null, |at| json!(iso_ms(at))) } else { now.clone() };
        now == wanted
    });
    if set.is_empty() || same {
        let out = conversation_out(&ctx, db, &place, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let after = change_object(&ctx, db, &place, &CONVERSATION, &row, &set).await?;
    keep_snooze(db, &after, deps.now()).await?;
    ctx.activity.event(BusinessEventInput::new(
        "conversations.updated",
        crate::tools::channels::json_map(json!({ "conversationId": id_of(&row), "status": s(&after, "status"), "starred": madops_base::js::truthy(get(&after, "starred")) })),
    ));
    if s(&after, "status") == "closed" && s(&row, "status") != "closed" {
        ctx.activity.event(BusinessEventInput { record_kind: Some("conversation".into()), record_id: Some(id_of(&row)), ..BusinessEventInput::new("conversations.closed", Map::new()) });
    }
    conversation_out(&ctx, db, &place, &after).await
}

static UUID_ISH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f-]{36}$").expect("uuid pattern"));

async fn snooze_end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let data = input.get("data");
    let conversation_id = data.and_then(|d| d.get("conversationId")).and_then(Value::as_str).map(str::to_owned);
    let until = data.and_then(|d| d.get("until")).and_then(Value::as_str).and_then(date_parse);
    let none = || kept(&ctx, json!({ "conversationId": null, "status": null }));
    if !take_due(db, input.get("eventId").and_then(Value::as_str).unwrap_or_default()).await? {
        return Ok(none());
    }
    let Some(conversation_id) = conversation_id.filter(|id| UUID_ISH.is_match(id)) else { return Ok(none()) };
    let row = one_of(
        db,
        "SELECT * FROM conversations WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(conversation_id.as_str())],
    )
    .await?;
    let Some(row) = row else { return Ok(none()) };
    let snoozed_until = ms(&row, "snoozed_until");
    let Some(until) = until.filter(|u| get(&row, "deleted_at").is_null() && s(&row, "status") == "snoozed" && snoozed_until == Some(*u)) else {
        return Ok(none());
    };
    let mut set = Map::new();
    set.insert("status".into(), json!("open"));
    set.insert("snoozed_until".into(), Value::Null);
    set.insert("unread_count".into(), z::number_value(num(&row, "unread_count").max(1.0)));
    set.insert("last_activity_at".into(), json!(iso_ms(deps.now().max(until))));
    let after = change_object(&ctx, db, &place, &CONVERSATION, &row, &set).await?;
    ctx.activity.event(BusinessEventInput::new(
        "conversations.updated",
        crate::tools::channels::json_map(json!({ "conversationId": id_of(&row), "status": s(&after, "status"), "starred": madops_base::js::truthy(get(&after, "starred")) })),
    ));
    Ok(json!({ "conversationId": id_of(&row), "status": s(&after, "status") }))
}

async fn mark(input: Value, ctx: Ctx, read: bool) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (rows, changed) = set_read(&ctx, db, &place, &ids_of(&input), read, deps.now()).await?;
    let out = json!({ "conversations": conversations_out(&ctx, db, &place, &rows).await? });
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn mark_read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    mark(input, ctx, true).await
}

async fn mark_unread(input: Value, ctx: Ctx) -> Result<Value, Error> {
    mark(input, ctx, false).await
}

async fn chat_spam_dnd(ctx: &Ctx, db: &Db, place: &Place, row: &Row) -> Result<(), Error> {
    if s(row, "channel") != "live-chat" || get(row, "channel_account_id").is_null() || get(row, "contact_id").is_null() {
        return Ok(());
    }
    let widget = one_of(
        db,
        "SELECT * FROM channel_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND channel = 'live-chat'",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(s(row, "channel_account_id"))],
    )
    .await?;
    let Some(widget) = widget else { return Ok(()) };
    let settings = widget_of(&widget);
    let channels: Vec<&str> = if truthy(settings.get("spam")) { spam_dnd(settings.get("spamAction").and_then(Value::as_str).unwrap_or_default()).to_vec() } else { Vec::new() };
    if channels.is_empty() || !may_do(ctx, place, "contacts", RoleAction::Edit).await? {
        return Ok(());
    }
    let set = call_tool(ctx, "contacts.dnd.set", json!({ "id": s(row, "contact_id"), "channels": channels, "on": true }), None).await?;
    if let CallResult::Err(error) = set {
        let code = error.code.as_str();
        if code != "not_found" && code != "forbidden" {
            return Err(error.into());
        }
    }
    Ok(())
}

async fn mark_spam(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_conversation(&ctx, db, &place, &id_in(&input), true, false).await?;
    if s(&row, "status") == "spam" {
        let out = conversation_out(&ctx, db, &place, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let mut set = Map::new();
    set.insert("status".into(), json!("spam"));
    set.insert("status_before_spam".into(), get(&row, "status").clone());
    set.insert("snoozed_until".into(), Value::Null);
    let after = change_object(&ctx, db, &place, &CONVERSATION, &row, &set).await?;
    chat_spam_dnd(&ctx, db, &place, &row).await?;
    conversation_out(&ctx, db, &place, &after).await
}

async fn mark_not_spam(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_conversation(&ctx, db, &place, &id_in(&input), true, false).await?;
    if s(&row, "status") != "spam" {
        let out = conversation_out(&ctx, db, &place, &row).await?;
        return Ok(kept(&ctx, out));
    }
    let back = if s(&row, "status_before_spam") == "closed" { "closed" } else { "open" };
    let mut set = Map::new();
    set.insert("status".into(), json!(back));
    set.insert("status_before_spam".into(), Value::Null);
    let after = change_object(&ctx, db, &place, &CONVERSATION, &row, &set).await?;
    conversation_out(&ctx, db, &place, &after).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let all = many(&ctx, db, &place, &ids_of(&input), true).await?;
    let live = all.iter().filter(|r| get(r, "deleted_at").is_null()).count();
    if live == 0 {
        let out = json!({ "conversations": conversations_out(&ctx, db, &place, &all).await? });
        return Ok(kept(&ctx, out));
    }
    if ctx.not_by_a_person() && !ctx.approved {
        let principal = &ctx.tenant.principal;
        let sponsor = principal.on_behalf_of.clone().unwrap_or_else(|| principal.id.clone());
        let agents: Vec<&str> = INTERNAL_AGENTS.iter().map(|k| k.as_str()).collect();
        let past = one_of(
            db,
            "SELECT count(*) AS n FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
           WHERE e.account_id = $1 AND e.sub_account_id = $2 AND e.action = 'conversations.delete' AND e.principal_kind = ANY ($3::text[])
             AND coalesce(e.on_behalf_of::text, e.principal_id) = $4 AND e.at > now() - interval '30 days' AND l.record_kind = 'conversation'",
            &[p(place.account_id.as_str()), p(place.sub_account_id.as_str()), crate::util::arr(&agents), p(sponsor.as_str())],
        )
        .await?;
        if past.map_or(0.0, |r| num(&r, "n")) + live as f64 > AGENT_DELETE_LIMIT {
            return Err(Error::NeedsPerson(NeedsPerson {
                kind: SensitiveKind::BulkDelete,
                message: "Deleting these would take this agent past 100 conversations in 30 days, so a person must approve.".to_owned(),
                count: None,
                cost: None,
                later: false,
            }));
        }
    }
    let at = iso_ms(deps.now());
    let mut out = Vec::new();
    for row in all {
        if get(&row, "deleted_at").is_null() {
            let mut set = Map::new();
            set.insert("deleted_at".into(), json!(at));
            out.push(change_object(&ctx, db, &place, &CONVERSATION, &row, &set).await?);
        } else {
            out.push(row);
        }
    }
    Ok(json!({ "conversations": conversations_out(&ctx, db, &place, &out).await? }))
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_conversation(&ctx, db, &place, &id_in(&input), true, true).await?;
    let Some(deleted) = ms(&row, "deleted_at") else {
        let out = conversation_out(&ctx, db, &place, &row).await?;
        return Ok(kept(&ctx, out));
    };
    if deps.now() - deleted > TRASH_DAYS * 86_400_000 {
        return Err(invalid("id", format!("This conversation is no longer in the trash: it was deleted more than {TRASH_DAYS} days ago.")).into());
    }
    let mut set = Map::new();
    set.insert("deleted_at".into(), Value::Null);
    let after = change_object(&ctx, db, &place, &CONVERSATION, &row, &set).await?;
    conversation_out(&ctx, db, &place, &after).await
}

async fn hearers(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_conversation(&ctx, db, &place, &id_in(&input), false, false).await?;
    let mut params = place_params(&place);
    params.push(p(id_of(&row)));
    let everyone = everyone_sight_sql(&ctx, &place, &mut params).await?;
    let last = one_of(
        db,
        &format!(
            "SELECT m.channel, m.body, m.from_address, m.at
               FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.direction = 'inbound' AND m.deleted_at IS NULL AND {everyone}
              ORDER BY m.at DESC, m.id DESC LIMIT 1"
        ),
        &params,
    )
    .await?;
    let last = last.unwrap_or_default();
    let contact = match ctx.tools().call("contacts.get", json!({ "id": s(&row, "contact_id") })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(_) => Value::Null,
    };
    let told = who_is_asked(db, &place, &row, input["userId"].as_str().map(str::to_owned), input["team"] == true).await?;
    let name = Some(contact_display_name(&contact)).filter(|n| !n.is_empty()).unwrap_or_else(|| "A Contact".to_owned());
    let someone_else = text(&last, "from_address").filter(|from| s(&last, "channel") == "email" && contact.as_object().is_some_and(|c| !is_own_address(c, from)));
    let person = crate::hears::person_at(db, &place, &id_of(&row)).await?;
    Ok(json!({
        "name": match someone_else { Some(from) => format!("{from}, who wrote about {name},"), None => name },
        "channel": text(&last, "channel").or_else(|| text(&row, "channel")),
        "lastMessage": slice(&hide_secrets(&text(&last, "body").unwrap_or_default()), 0, Some(200)),
        "answered": ms(&last, "at").is_some_and(|at| person > Some(at)),
        "userIds": told.theirs,
        "others": told.others,
    }))
}

async fn hearer_names(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_conversation(&ctx, db, &place, &id_in(&input), false, false).await?;
    let asked = who_is_asked(db, &place, &row, input["userId"].as_str().map(str::to_owned), false).await?.theirs;
    let names = rows_of(db, "SELECT name FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[]) ORDER BY array_position($2::uuid[], id)", &[p(place.account_id.as_str()), crate::util::arr(&asked)]).await?;
    Ok(json!({ "names": names.iter().map(|n| s(n, "name")).collect::<Vec<_>>() }))
}

async fn assign(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation_id = id_in(&input);
    let assignee = input.get("assigneeId").and_then(Value::as_str).map(str::to_owned);
    let mut row = visible_conversation(&ctx, db, &place, &conversation_id, assignee.is_none(), false).await?;
    if assignee.is_some() {
        for _ in 0..3 {
            let contact_id = s(&row, "contact_id");
            lock_records(db, &place, std::slice::from_ref(&contact_id)).await?;
            row = visible_conversation(&ctx, db, &place, &conversation_id, true, false).await?;
            if get(&row, "contact_id").as_str() == Some(contact_id.as_str()) {
                break;
            }
        }
    }
    if text(&row, "assignee_id") == assignee {
        let out = conversation_out(&ctx, db, &place, &row).await?;
        return Ok(kept(&ctx, out));
    }
    if let Some(assignee) = &assignee {
        let name = require_staff(db, &place, assignee, "assigneeId").await?;
        let role = role_of(db, &place, assignee).await?;
        if !role.is_some_and(|r| allows(&r, MODULE, RoleAction::View)) {
            return Err(invalid("assigneeId", format!("{name} may not view Conversations, so they cannot be assigned one.")).into());
        }
        let contact_id = s(&row, "contact_id");
        let found = find_records(db, &place, std::slice::from_ref(&contact_id), true).await?;
        if let Some(record) = found.get(&contact_id).filter(|r| !r.follower_ids.contains(assignee)).cloned() {
            let mut next = state_of(&record.shared());
            next.follower_ids.push(assignee.clone());
            next.follower_ids.sort();
            let loader = defs_loader(db, &place);
            let lines = save_states(db, &place, &[StateChange { record, next }], &loader, SaveOptions::default()).await?;
            record_lines(&ctx, &lines, None);
        }
    }
    let mut set = Map::new();
    set.insert("assignee_id".into(), json!(assignee));
    let after = change_object(&ctx, db, &place, &CONVERSATION, &row, &set).await?;
    let me = acting_user(&ctx.tenant);
    let by_agent = ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent;
    let notify: Vec<String> = assignee.iter().filter(|a| !by_agent && Some(a.as_str()) != me.as_deref()).cloned().collect();
    ctx.activity.event(BusinessEventInput {
        record_kind: Some("contact".to_owned()),
        record_id: Some(s(&row, "contact_id")),
        ..BusinessEventInput::new(
            "conversations.assigned",
            crate::tools::channels::json_map(json!({
                "conversationId": id_of(&row),
                "assigneeId": assignee,
                "assignedBy": me,
                "notify": { "userIds": notify, "kind": "record.assigned", "title": "A conversation was assigned to you", "recordId": id_of(&row) },
            })),
        )
    });
    conversation_out(&ctx, db, &place, &after).await
}

static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").expect("not word"));
fn index_of(haystack: &[u16], needle: &[u16]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn is_pair_start(units: &[u16], i: usize) -> bool {
    (0xD800..0xDC00).contains(&units[i]) && units.get(i + 1).is_some_and(|n| (0xDC00..0xE000).contains(n))
}

fn snippet_of(body: &str, words: &[String]) -> String {
    let units: Vec<u16> = body.encode_utf16().collect();
    let lower: Vec<u16> = to_lower(body).encode_utf16().collect();
    let mut first: i64 = -1;
    for word in words {
        let w: Vec<u16> = word.encode_utf16().collect();
        if let Some(index) = index_of(&lower, &w) {
            if first == -1 || (index as i64) < first {
                first = index as i64;
            }
        }
    }
    if first > 0 && lower.len() != units.len() {
        let mut offset: i64 = 0;
        for ch in body.chars() {
            first -= to_lower(&ch.to_string()).encode_utf16().count() as i64;
            if first < 0 {
                break;
            }
            offset += ch.len_utf16() as i64;
        }
        first = offset;
    }
    let mut at = (first - 40).max(0) as usize;
    if at > 0 && is_pair_start(&units, at - 1) {
        at -= 1;
    }
    let mut end = (at + 160).min(units.len());
    if end > 0 && is_pair_start(&units, end - 1) {
        end -= 1;
    }
    format!(
        "{}{}{}",
        if at > 0 { "\u{2026}" } else { "" },
        String::from_utf16_lossy(&units[at..end]),
        if end < units.len() { "\u{2026}" } else { "" }
    )
}

async fn conversations_with(ctx: &Ctx, db: &Db, place: &Place, q: &str, channel: Option<&str>) -> Result<Vec<Value>, Error> {
    let people = match call_tool(ctx, "search.query", json!({ "q": q, "kinds": ["contact"] }), None).await? {
        CallResult::Err(e) if e.code == ErrorCode::Forbidden => return Ok(Vec::new()),
        found => found.into_result()?,
    };
    let ids: Vec<String> = people.get("hits").and_then(Value::as_array).into_iter().flatten().map(id_in).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut params: Vec<Param> = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str())];
    let filter = channel.map_or_else(|| json!({}), |channel| json!({ "channel": channel }));
    let where_ = filter_sql(&filter, ctx, place, &mut params, false).await?;
    params.push(crate::util::arr(&ids));
    let at = params.len();
    let found = rows_of(
        db,
        &format!("SELECT c.* FROM conversations c WHERE {where_} AND c.contact_id = ANY (${at}::uuid[]) ORDER BY array_position(${at}::uuid[], c.contact_id), c.last_activity_at DESC, c.id DESC LIMIT 20"),
        &params,
    )
    .await?;
    conversations_out(ctx, db, place, &found).await
}

async fn search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let q = input.get("q").and_then(Value::as_str).unwrap_or_default();
    let words: Vec<String> = NOT_WORD.split(&to_lower(q)).filter(|w| !w.is_empty()).map(str::to_owned).collect();
    if words.is_empty() {
        return Err(invalid("q", "A search needs a query: type a word to look for.").into());
    }
    let mut params: Vec<Param> = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str())];
    let Some(index) = deps.search() else {
        return Err(Error::other("conversations.search needs the text index (createConversations search), which this composition does not give"));
    };
    let channel = input.get("channel").and_then(Value::as_str);
    let from = input.get("from").and_then(Value::as_str);
    let to = input.get("to").and_then(Value::as_str);
    let candidates = message_candidates(index.as_ref(), &place.sub_account_id, q, channel, from, to).await?;
    let mut where_ = vec![
        "m.sub_account_id = $1".to_owned(),
        "m.account_id = $2".to_owned(),
        SEARCHED_SQL.to_owned(),
        "m.deleted_at IS NULL".to_owned(),
        "c.deleted_at IS NULL".to_owned(),
    ];
    where_.push(visible_sql("m.contact_id", &ctx.visibility, &mut params));
    where_.push(message_sight_sql(&ctx, &place, &mut params).await?);
    params.push(crate::util::arr(&candidates));
    where_.push(format!("m.id = ANY (${}::uuid[])", params.len()));
    let mut found = rows_of(
        db,
        &format!(
            "SELECT m.id, m.conversation_id, m.contact_id, m.channel, m.body, m.subject, m.purpose, m.at FROM messages m
         JOIN conversations c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.conversation_id
         WHERE {} ORDER BY m.at DESC, m.id DESC",
            where_.join(" AND ")
        ),
        &params,
    )
    .await?;
    let imported = "SELECT id, contact_id, channel, body, subject, at FROM conversation_history WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])";
    let imported = rows_of(db, imported, &[p(place.sub_account_id.as_str()), p(place.account_id.as_str()), crate::util::arr(&candidates)]).await?;
    let seen = seen_contacts(&ctx, db, &place, &imported.iter().map(|h| s(h, "contact_id")).collect::<Vec<_>>()).await?;
    found.extend(imported.into_iter().filter(|h| seen.contains(&s(h, "contact_id"))));
    found.sort_by_cached_key(|m| std::cmp::Reverse((ms(m, "at"), id_of(m))));
    let limit = input.get("limit").and_then(Value::as_f64).map_or(20, |l| l as usize);
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => Some(0),
        Some(cursor) => parse_int(cursor),
    };
    let Some(offset) = offset.filter(|o| *o >= 0).map(|o| o as usize) else {
        return Err(invalid("cursor", "This cursor is not valid; search again.").into());
    };
    let page: Vec<&Row> = found.iter().skip(offset).take(limit).collect();
    let next = offset + page.len();
    let hidden_fields = contact_sight(&ctx, &place).await?.hidden_fields;
    let people = if offset == 0 && from.is_none() && to.is_none() { conversations_with(&ctx, db, &place, q, channel).await? } else { Vec::new() };
    Ok(json!({
        "conversations": people,
        "hits": page.iter().map(|m| json!({
            "messageId": id_of(m),
            "conversationId": opt_str(get(m, "conversation_id")),
            "contactId": s(m, "contact_id"),
            "channel": s(m, "channel"),
            "snippet": snippet_of(&words_seen(m, &s(m, "body"), &hidden_fields), &words),
            "at": iso_at(m, "at"),
        })).collect::<Vec<_>>(),
        "count": found.len(),
        "cursor": if next < found.len() { json!(next.to_string()) } else { Value::Null },
    }))
}

pub(crate) fn words_and_link(m: &Value) -> String {
    let link = m["shared"]["url"].as_str().filter(|_| matches!(m["shared"]["kind"].as_str(), Some("post" | "reel")));
    m["body"].as_str().filter(|b| !b.is_empty()).into_iter().chain(link).collect::<Vec<_>>().join("\n")
}

fn call_line(m: &Value) -> String {
    match m.get("call").filter(|c| madops_base::js::truthy(c)) {
        Some(call) => {
            let seconds = call.get("durationSeconds").filter(|d| !d.is_null()).map(|d| format!(", {} s", str_of(d))).unwrap_or_default();
            format!("{} call, {}{seconds}", str_of(call.get("direction").unwrap_or(&Value::Null)), str_of(call.get("result").unwrap_or(&Value::Null)))
        }
        None => words_and_link(m),
    }
}

#[allow(clippy::too_many_lines)]
async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let from = input.get("from").and_then(Value::as_str).map(str::to_owned);
    let to = input.get("to").and_then(Value::as_str).map(str::to_owned);
    if let (Some(f), Some(t)) = (&from, &to) {
        if t < f {
            return Err(invalid("to", format!("The range ends ({t}) before it starts ({f}).")).into());
        }
    }
    let format = input.get("format").and_then(Value::as_str).unwrap_or("csv").to_owned();
    let ids: Vec<String> = input.get("conversationIds").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let mut lines: Vec<Vec<String>> = Vec::new();
    let mut parts = vec![header_csv(&["conversation", "at", "direction", "kind", "channel", "from", "to", "status", "text", "files"].map(str::to_owned)).into_bytes()];
    let mut buffered = 0usize;
    let mut read: Vec<ExportedConversation> = Vec::new();
    let mut entries = 0usize;
    let db = db_of(&ctx)?;
    let zone = place_zone(db, &place).await?;
    let seen_as = contact_sight(&ctx, &place).await?;
    let within = (from.as_deref().map(|day| start_of_day(day, &zone)), to.as_deref().map(|day| start_of_day(&add_days(day, 1), &zone)));
    {
        for id in &ids {
            let conversation = visible_conversation(&ctx, db, &place, id, false, false).await?;
            let mut params: Vec<Param> = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&conversation)), p(within.0.map(iso_ms)), p(within.1.map(iso_ms))];
            let sight = message_sight_sql(&ctx, &place, &mut params).await?;
            let found = rows_of(
                db,
                &format!(
                    "SELECT m.* FROM messages m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.conversation_id = $3 AND m.deleted_at IS NULL AND NOT (m.kind = 'comment' AND m.direction = 'internal')
             AND ($4::timestamptz IS NULL OR m.at >= $4) AND ($5::timestamptz IS NULL OR m.at < $5) AND {sight} ORDER BY m.at, m.id"
                ),
                &params,
            )
            .await?;
            let messages = messages_out(db, &place, &found, &seen_as).await?;
            entries += messages.len();
            if format == "pdf" {
                read.push(ExportedConversation { contact_id: s(&conversation, "contact_id"), messages });
                continue;
            }
            for m in &messages {
                let line_text = call_line(m);
                let field = |k: &str| m.get(k).map(str_of).unwrap_or_default();
                let to_list: Vec<String> = m.get("to").and_then(Value::as_array).map(|a| a.iter().map(str_of).collect()).unwrap_or_default();
                let files: Vec<String> = m.get("attachments").and_then(Value::as_array).map(|a| a.iter().map(|f| f.get("fileName").map(str_of).unwrap_or_default()).collect()).unwrap_or_default();
                buffered += line_text.encode_utf16().count();
                lines.push(vec![id_of(&conversation), field("at"), field("direction"), field("kind"), field("channel"), field("from"), to_list.join(" "), field("status"), line_text, files.join("; ")]);
                if lines.len() >= 1_024 || buffered >= 1_048_576 {
                    parts.push(csv_bytes(&lines));
                    lines.clear();
                    buffered = 0;
                    tokio::task::yield_now().await;
                }
            }
        }
    }
    let content: Vec<u8>;
    let mut name = format!("conversations-{}.csv", slice(&iso_ms(deps.now()), 0, Some(10)));
    if format == "csv" {
        if !lines.is_empty() {
            parts.push(csv_bytes(&lines));
        }
        content = parts.concat();
    } else {
        let pdf = export_pdf(&ctx, &deps.platform.seams, ExportInput { conversations: read, from: from.clone(), to: to.clone(), within, now: deps.now(), owner: place.sub_account_id.clone() }).await?;
        content = pdf.bytes;
        name = pdf.name;
    }
    let export_id = new_id();
    let principal = &ctx.tenant.principal;
    let file = add_owned_file(
        db,
        &place,
        deps.files()?.as_ref(),
        OwnedFile {
            owner_kind: EXPORT_OWNER,
            owner_id: &export_id,
            name: &name,
            content_type: if format == "csv" { "text/csv" } else { "application/pdf" },
            content: &content,
            created_by: CreatedBy { kind: principal.kind.as_str().to_owned(), id: principal.id.clone() },
        },
    )
    .await?;
    let hidden = hidden_addresses(&seen_as.hidden_fields);
    let mut held: Vec<String> = Vec::new();
    if !hidden.email {
        held.push("email".to_owned());
    }
    if !hidden.phone {
        held.push("phone".to_owned());
    }
    let mut export_holds = ExportHolds::default();
    export_holds.fields.insert("contact".to_owned(), HeldKeys::Keys(held));
    let holds = holds_json(&export_holds);
    db.execute(
        "INSERT INTO conversation_exports (sub_account_id, account_id, id, file_id, format, holds, created_by_kind, created_by_id, created_for)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(export_id.as_str()),
            p(file.id.as_str()),
            p(format.as_str()),
            crate::util::js(&holds),
            p(principal.kind.as_str()),
            p(principal.id.as_str()),
            p(acting_user(&ctx.tenant)),
        ],
    )
    .await?;
    ctx.activity.event(BusinessEventInput::new(
        "conversations.exported",
        crate::tools::channels::json_map(json!({ "fileId": file.id, "conversationIds": ids, "format": format, "entryCount": entries })),
    ));
    let link = call_tool(&ctx, "records.files.link", json!({ "fileId": file.id }), None).await?;
    let data = match link {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    Ok(json!({ "fileId": file.id, "url": data.get("url"), "expiresAt": data.get("expiresAt"), "entryCount": entries }))
}

async fn sender_find(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let phone = input.get("phone").and_then(Value::as_str).unwrap_or_default();
    let found = contacts_with(&ctx, "phone", phone).await?;
    if found.is_empty() {
        return Ok(json!({ "contactId": null }));
    }
    let ids: Vec<String> = found.iter().map(id_of).collect();
    let holder = newest_holder(db_of(&ctx)?, &place_of(&ctx.tenant)?, &ids).await?;
    Ok(json!({ "contactId": holder }))
}

fn many_input() -> z::Schema {
    z::object([("ids", z::array(id()).min(1.0).max(500.0))])
}

fn many_output() -> z::Schema {
    z::object([("conversations", z::array(conversation()))])
}

fn bulk(kind: SensitiveKind, key: &'static str) -> Option<Sensitivity> {
    Some(Sensitivity {
        kind,
        applies_to: Some(Arc::new(move |input: &Value| input.get(key).and_then(Value::as_array).is_some_and(|a| a.len() > AGENT_BULK_LIMIT))),
        agents_only: false,
        agents_at_run_time: false,
    })
}

#[allow(clippy::too_many_lines)]
pub fn tools() -> Vec<Tool> {
    let list_tool = record_tool(Tool {
        name: "conversations.list",
        title: "Open the inbox",
        description: "Use this to see the inbox: the Sub-account's conversations on every Channel, newest activity first, each with its Contact, last message and unread count. Read one with conversations.messages.list. Spam shows with its status, or among the rest with includeSpam. Set totalsOnly for the whole inbox count and unreadTotal without conversations or views.",
        input: z::object([
            ("filter", json_param(conversation_filter()).optional()),
            ("viewId", id().optional()),
            ("includeSpam", z::query_boolean().optional()),
            ("trash", z::query_boolean().optional()),
            ("sort", z::enumeration(&["newest", "oldest", "waiting"]).optional()),
            ("cursor", z::string().optional()),
            ("limit", z::coerce_number().int().min(1.0).optional()),
            ("totalsOnly", z::query_boolean().optional()),
            ("typedKnown", z::platform_field(z::boolean()).optional().describe("Only the website chats a stranger may have joined to the Contact by typing its address, or only the rest.")),
            ("withMessage", z::platform_field(id()).optional()),
        ]),
        output: z::object([
            ("conversations", z::array(conversation())),
            ("count", z::number().int().nonnegative()),
            ("unreadTotal", z::number().int().nonnegative()),
            ("views", z::array(crate::schemas::view())),
            ("cursor", z::string().nullable()),
            ("imported", z::literal(json!(true)).optional().describe("The Contact in the filter has no conversation, but messages or calls an import brought: read them with conversations.messages.list and contactId.")),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        needs: vec![ToolNeed { action: RoleAction::Delete, module: None, for_: "the trash", when: Some(Arc::new(|input: &Value| input.get("trash") == Some(&Value::Bool(true)))) }],
        examples: vec![json!({}), json!({ "filter": { "unread": true, "channel": "sms" }, "limit": 20 })],
        mcp_core: true,
        handler: handler(list),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "conversations.get",
        title: "Open a conversation",
        description: "Use this to open one conversation (id from conversations.list): its Contact, Channel, last message and open Ticket. Opening it marks it read for everyone unless markRead is false.",
        input: z::object([("id", id()), ("markRead", z::query_boolean().optional())]),
        output: conversation().extend([(
            "imported",
            z::literal(json!(true)).optional().describe("An import brought past messages or calls of its Contact: conversations.messages.list gives them too with history."),
        ), (
            "answerChannel",
            entry_channel().nullable().describe("The Channel a message goes on when none is named: the one the Contact last wrote on, else the one your team last used, else one that reaches them."),
        ), (
            "replies",
            z::array(z::object([
                ("channelAccountId", id()),
                ("channel", entry_channel()),
                ("wroteAt", instant().nullable().describe("Their last direct message there.")),
                ("openUntil", instant().nullable().describe("Until when you can answer that without a template; a past time means it is closed, null that the Channel has no limit.")),
                ("privateReplyTo", id().nullable().describe("Their newest comment that can still get its one private reply.")),
                ("reactions", z::object([("emoji", z::array(z::string()).describe("The only ones it takes; empty for any.")), ("takeBack", z::boolean())]).nullable().describe("How you can react to what they wrote there (conversations.messages.react). Null when you can't.")),
            ]))
            .describe("The Channel accounts, email aside, the Contact has written to."),
        ), (
            "senders",
            z::array(z::object([
                ("channel", entry_channel()),
                ("channelAccountId", id().nullable()),
                ("from", z::string().nullable().describe("For email, the address.")),
                ("to", z::array(z::string()).describe("Whom an answer can go to, the one it goes to first. For email: whoever wrote last, who may not be the Contact, then the Contact's own address. For SMS and WhatsApp: the Contact's own numbers, the one that wrote last first. \"hidden\" stands for what you may not see. Else empty.")),
            ]))
            .describe("Per Channel, what a message goes from when none is picked: where their last message on it came in, else the default."),
        ), (
            "draftAddresses",
            draft_addresses().extend([("gone", z::boolean().describe("Somebody it was kept for is left out, no longer valid or hidden from you: ask whom it goes to."))]).nullable().describe("Where your own draft here goes, as you left it. Null when that was not kept."),
        ), (
            "typed",
            z::array(z::string()).describe("The name, email and phone last typed in the website chat that the Contact doesn't have: they prove nothing, and nobody put them on file."),
        )]),
        tables: vec![],
        includes: vec![ADDRESSES, "consent.check", SMS_ESTIMATE, EMAIL_SENDER],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID, "markRead": false })],
        mcp_core: true,
        handler: handler(get_one),
        ..Tool::default()
    });
    let hearers_tool = record_tool(Tool {
        name: "conversations.hearers.get",
        title: "Read who a waiting conversation is for",
        description: "For the notice that a conversation waits for a person only: whose it is, the Channel and words of the last message, whether a person has written since, and whom to tell: the User named, else its assignee, else its Contact's owner, else the business's Owner and Admins, and as others the rest of its team, who find it in the app; with team, as if it were nobody's.",
        input: z::object([("id", id()), ("userId", id().nullable()), ("team", z::boolean().optional())]),
        output: z::object([("name", z::string()), ("channel", z::string().nullable()), ("lastMessage", z::string()), ("answered", z::boolean()), ("userIds", z::array(id())), ("others", z::array(id()))]),
        tables: vec![],
        platform_calls: vec!["contacts.get"],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: vec![PrincipalKind::System],
        nested_in: Some(vec!["live-ai-agents.waiting.tell", "live-ai-agents.work.lost"]),
        examples: vec![json!({ "id": EXAMPLE_ID, "userId": null })],
        handler: handler(hearers),
        ..Tool::default()
    });
    let hearer_names_tool = record_tool(Tool {
        name: "conversations.hearers.names",
        title: "Name who a waiting conversation is for",
        description: "For a Live AI agent handing a conversation over only: the names of the people who are told that it waits.",
        input: z::object([("id", id()), ("userId", id().nullable())]),
        output: z::object([("names", z::array(z::string()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: vec![PrincipalKind::LiveAiAgent],
        nested_in: Some(vec!["live-ai-agents.handoff"]),
        examples: vec![json!({ "id": EXAMPLE_ID, "userId": null })],
        handler: handler(hearer_names),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "conversations.update",
        title: "Close, reopen, snooze or star a conversation",
        description: "Closes or reopens a conversation, snoozes it until a time (it comes back unread then, or as soon as the Contact writes), or stars it. snoozeUntil null ends a snooze.",
        input: z::object([
            ("id", id()),
            ("status", z::enumeration(&["open", "closed"]).optional()),
            ("snoozeUntil", instant().nullable().optional()),
            ("starred", z::boolean().optional()),
        ]),
        output: conversation(),
        tables: vec!["conversations"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID, "status": "closed" }), json!({ "id": EXAMPLE_ID, "starred": true })],
        handler: handler(update),
        ..Tool::default()
    });
    let snooze_tool = record_tool(Tool {
        name: SNOOZE_TOOL,
        title: "End a conversation's snooze",
        description: "For the platform's timers only: at a snooze's end, the conversation comes back open, unread and at the top of the inbox, unless it was woken, closed or snoozed again since.",
        input: due_event(),
        output: z::object([("conversationId", id().nullable()), ("status", z::string().nullable())]),
        tables: vec!["conversations"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A snooze that ended stays ended; snooze the conversation again."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::Edit),
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": SNOOZE_EVENT,
            "recordKind": null,
            "recordId": null,
            "data": { "conversationId": EXAMPLE_ID, "until": "2027-01-18T09:00:00.000Z" },
            "activityId": null,
            "occurredAt": "2027-01-18T09:00:00.000Z",
        })],
        handler: handler(snooze_end),
        ..Tool::default()
    });
    let mark_read_tool = record_tool(Tool {
        name: "conversations.mark-read",
        title: "Mark conversations read",
        description: "Marks one or many conversations read for everyone in the Sub-account, as one change that can be undone.",
        input: many_input(),
        output: many_output(),
        tables: vec!["conversations"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(mark_read),
        ..Tool::default()
    });
    let mark_unread_tool = record_tool(Tool {
        name: "conversations.mark-unread",
        title: "Mark conversations unread",
        description: "Marks one or many conversations unread for everyone in the Sub-account, as one change that can be undone.",
        input: many_input(),
        output: many_output(),
        tables: vec!["conversations"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(mark_unread),
        ..Tool::default()
    });
    let mark_spam_tool = record_tool(Tool {
        name: "conversations.mark-spam",
        title: "Mark a conversation as spam",
        description: "Moves a conversation to the spam view. Later messages from the sender go there too, with no Notification and no inbound event. It is not a consent withdrawal: the Contact stays, and messages to them still go. A live chat whose chat widget has spam protection on with a Do Not Disturb action also turns on the Contact's Do Not Disturb for texts, email or both, as that action says (contacts.dnd.set, part of this call), when the caller's Role may edit Contacts; without that right the conversation is still marked spam and Do Not Disturb is left as it is. Undo puts both back.",
        input: z::object([("id", id())]),
        output: conversation(),
        tables: vec!["conversations"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        includes: vec!["contacts.dnd.set"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(mark_spam),
        ..Tool::default()
    });
    let mark_not_spam_tool = record_tool(Tool {
        name: "conversations.mark-not-spam",
        title: "Mark a conversation not spam",
        description: "Brings a conversation back from the spam view, with everything that arrived meanwhile.",
        input: z::object([("id", id())]),
        output: conversation(),
        tables: vec!["conversations"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(mark_not_spam),
        ..Tool::default()
    });
    let remove_tool = record_tool(Tool {
        name: "conversations.delete",
        title: "Delete conversations",
        description: "Moves conversations to the trash, where they can be restored for 90 days with their messages, comments and files. A reply staff scheduled in one doesn't go while it is there. The Contact stays, and a new message from them starts a new conversation. An internal agent deleting more than 20 in one call, or 100 in 30 days, waits for a person.",
        input: many_input(),
        output: many_output(),
        tables: vec!["conversations"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Delete),
        sensitive: bulk(SensitiveKind::BulkDelete, "ids"),
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(remove),
        ..Tool::default()
    });
    let restore_tool = record_tool(Tool {
        name: "conversations.restore",
        title: "Restore a conversation",
        description: "Brings a conversation back from the trash, within 90 days, with its messages, comments and files.",
        input: z::object([("id", id())]),
        output: conversation(),
        tables: vec!["conversations"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Delete),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(restore),
        ..Tool::default()
    });
    let assign_tool = record_tool(Tool {
        name: "conversations.assign",
        title: "Assign a conversation",
        description: "Assigns a conversation to one User, or to nobody. The assignee gets a Notification and follows the Contact, so a User limited to their own Records still sees it; the Contact's owner stays. Only Users who reach the Sub-account and may view Conversations can be assigned.",
        input: z::object([("id", id()), ("assigneeId", id().nullable())]),
        output: conversation(),
        tables: vec!["conversations", "record_state", "record_followers"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID, "assigneeId": null })],
        handler: handler(assign),
        ..Tool::default()
    });
    let search_tool = record_tool(Tool {
        name: "conversations.search",
        title: "Search conversations",
        description: "Searches the conversations the caller may see, forgiving a typo, optionally on one Channel and between two times. conversations are those with a Contact whose name, phone or email matches, best match first, on the first page of a search with no times. hits are message text and the transcripts of calls and voicemails, newest first; each names its message (or call entry) and conversation. One an import brought is on its Contact, in no conversation: its conversationId is null.",
        input: z::object([
            ("q", z::string()),
            ("channel", channel_kind().optional()),
            ("from", instant().optional()),
            ("to", instant().optional()),
            ("cursor", z::string().optional()),
            ("limit", z::coerce_number().int().min(1.0).max(100.0).optional()),
        ]),
        output: z::object([
            ("conversations", z::array(conversation())),
            (
                "hits",
                z::array(z::object([
                    ("messageId", id()),
                    ("conversationId", id().nullable()),
                    ("contactId", id()),
                    ("channel", entry_channel()),
                    ("snippet", z::string()),
                    ("at", instant()),
                ])),
            ),
            ("count", z::number().int().nonnegative()),
            ("cursor", z::string().nullable()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "q": "invoice" })],
        handler: handler(search),
        ..Tool::default()
    });
    let export_tool = record_tool(Tool {
        name: "conversations.export",
        title: "Export conversations",
        description: "Exports conversations, with their messages, call entries and a list of their files, as a PDF or a CSV, holding only what the caller may see, shared through a short-lived link. Exporting more than 20 at once is a bulk export: an internal agent waits for a person.",
        input: z::object([
            ("conversationIds", z::array(id()).min(1.0).max(1000.0)),
            ("format", z::enumeration(&["pdf", "csv"])),
            ("from", local_date().optional()),
            ("to", local_date().optional()),
        ]),
        output: z::object([("fileId", id()), ("url", z::url()), ("expiresAt", instant()), ("entryCount", z::number().int().nonnegative())]),
        tables: vec!["owned_files", "record_file_blobs", "conversation_exports"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An export is a disclosure: what was shared cannot be taken back."),
        permission: permission(RoleAction::Export),
        includes: vec!["records.files.link"],
        sensitive: bulk(SensitiveKind::BulkExport, "conversationIds"),
        examples: vec![json!({ "conversationIds": [EXAMPLE_ID], "format": "csv" })],
        handler: handler(export),
        ..Tool::default()
    });
    let sender_tool = record_tool(Tool {
        name: "conversations.senders.find",
        title: "Find the Contact a phone writes as",
        description: "The Contact a text from this phone is filed under: the one Contact holding it, or of several, the one whose conversation is newest. Null when none holds it. The phone module asks it for a call ringing in or placed to a number, so the call goes where the person's texts go; it runs only inside those calls and changes nothing.",
        input: z::object([("phone", z::string().trim().min(1.0).max(32.0))]),
        output: z::object([("contactId", id().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: vec![PrincipalKind::Provider],
        nested_in: Some(vec!["calls.status.report", "calls.start"]),
        examples: vec![json!({ "phone": "+12025550143" })],
        handler: handler(sender_find),
        ..Tool::default()
    });
    vec![
        list_tool,
        get_tool,
        hearers_tool,
        hearer_names_tool,
        update_tool,
        snooze_tool,
        mark_read_tool,
        mark_unread_tool,
        mark_spam_tool,
        mark_not_spam_tool,
        remove_tool,
        restore_tool,
        assign_tool,
        search_tool,
        export_tool,
        sender_tool,
    ]
}

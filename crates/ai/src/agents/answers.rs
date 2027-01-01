// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::kit::OWN_FOR_MS;
use madops_base::json::iso_ms;
use madops_base::record::{Place, changed, db_of, invalid, json_param, not_found, one, place_of, rows};
use madops_base::tenant::{PrincipalKind, is_the_team};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, ToolScope, UndoRule, VisitorEntry, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::agents::actions::live_definition;
use crate::agents::definition::{CODE_CHECK, is_open};
use crate::agents::runtime::{ENTRIES_READ, HELD_CALLS, ThreadRow, by_agent, channel_words, consent_stops, data_of, keep_made, stays_quiet, switched_off, thread_of, widget_rules, written_since};
use crate::agents::tools::THREAD_KIND;
use crate::caps::agent_cap;
use crate::shapes::js_trim;
use crate::tools::conversation::entries_of;

pub(crate) const MODEL_AWAY: &str = "The AI model gave no answer.";
pub(crate) const NOT_ANSWERED: &str = "The AI agent could not answer a message.";
const STILL_ANSWERS_MS: i64 = 3 * 86_400_000;
pub(crate) const BACK_AFTER_MINUTES: i64 = 30;

const HOUR_MS: i64 = 3_600_000;
const CHAT_ANSWERS_AN_HOUR: i64 = 100;
const ADDRESS_ANSWERS_AN_HOUR: i64 = 300;

const WHYS: [&str; 11] = ["not-live", "switched-off", "hours", "suggests", "person", "contact-off", "opted-out", "cap", "wallet", "comment", "busy"];

pub(crate) struct Holder {
    pub id: String,
    pub name: String,
    pub live: bool,
    pub published: bool,
}

pub(crate) async fn agent_of(db: &Db, place: &Place, accounts: &[String], handed_to: Option<&str>) -> Result<Option<Holder>, Error> {
    let found = one(
        db,
        "SELECT id, name, live_version IS NOT NULL AS live, latest_version IS NOT NULL AS published FROM ai_agents
          WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ((id = $4::uuid AND live_version IS NOT NULL) OR channel_account_ids && $3::uuid[])
          ORDER BY (id = $4::uuid AND live_version IS NOT NULL) IS TRUE DESC, live_version IS NULL, created_at, id LIMIT 1",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::array(accounts), Param::from(handed_to.filter(|h| !h.is_empty()).map(str::to_owned))],
    )
    .await?;
    Ok(found.map(|r| Holder { id: r.string("id"), name: r.string("name"), live: r.bool("live") == Some(true), published: r.bool("published") == Some(true) }))
}

pub(crate) fn kept_for_closed(widget: &Value, now: i64) -> bool {
    widget["agentMode"] == "outside-hours" && !widget["officeHours"].is_null() && is_open(Some(&widget["officeHours"]), now)
}

pub(crate) fn person_since(person_at: Option<i64>, thread: Option<&ThreadRow>) -> bool {
    let its = thread.and_then(|t| t.handed_back_at.max(t.last_agent_at));
    person_at.is_some_and(|at| its.is_none_or(|its| at > its))
}

fn back_after(def: &Value) -> Option<i64> {
    Some(def["backAfterMinutes"].as_i64().unwrap_or(BACK_AFTER_MINUTES)).filter(|minutes| *minutes > 0)
}

pub(crate) fn answered_elsewhere(message: &Value) -> bool {
    message["direction"] == "internal" && message["inReplyTo"]["kind"] == "answer"
}

pub(crate) fn sent_by_person(message: &Value) -> bool {
    (message["direction"] == "outbound" || answered_elsewhere(message)) && message["bulkJobId"].is_null() && message["author"]["kind"].as_str().is_some_and(|kind| is_the_team(kind) || kind == "business-app")
}

pub(crate) fn by_person(message: &Value) -> bool {
    let call = &message["call"];
    let talked = call.is_null() || call["result"] == "answered" && call["byAiAgent"] != true;
    talked && sent_by_person(message) && (message["author"]["kind"] == "business-app" || matches!(message["purpose"].as_str(), None | Some("informational:conversation" | "informational:utility")))
}

fn said_at(message: &Value) -> Option<i64> {
    message["call"]["answeredAt"].as_str().or(message["at"].as_str()).and_then(date_parse)
}

pub(crate) fn last_person_at(entries: &[Value]) -> Option<i64> {
    entries.iter().filter(|m| by_person(m)).filter_map(said_at).max()
}

pub(crate) fn talked_since(entries: &[Value], message: &Value) -> bool {
    entries.iter().any(|m| m["call"].is_object() && by_person(m) && said_at(m) > said_at(message))
}

#[derive(Default)]
pub(crate) struct Asked {
    pub conversation_id: Option<String>,
    pub contact_id: Option<String>,
    pub accounts: Vec<String>,
    pub widget: Value,
    pub person_at: Option<i64>,
    pub person_id: Option<String>,
    pub channel: Option<String>,
    pub from: Option<String>,
    pub follow_up: Option<String>,
    pub unanswered: Option<String>,
    pub comment: bool,
}

pub(crate) struct Stop {
    pub code: &'static str,
    pub why: String,
    pub until: Option<i64>,
}

impl Stop {
    pub fn ends_turn(&self) -> bool {
        !matches!(self.code, "suggests" | "cap" | "wallet")
    }

    pub fn off(&self) -> bool {
        matches!(self.code, "not-live" | "switched-off" | "contact-off")
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Waiting {
    pub at: i64,
    pub why: String,
    pub user_id: Option<String>,
}

impl Waiting {
    pub fn agent_failed(&self) -> bool {
        self.why == MODEL_AWAY || self.why == NOT_ANSWERED
    }
}

pub(crate) struct Answers {
    pub agent: Option<Holder>,
    pub stop: Option<Stop>,
    pub waiting: Option<Waiting>,
}

pub(crate) async fn answers_now(ctx: &Ctx, asked: &Asked) -> Result<Answers, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let thread = match &asked.conversation_id {
        Some(id) => thread_of(db, &place, id).await?,
        None => None,
    };
    let agent = agent_of(db, &place, &asked.accounts, thread.as_ref().and_then(|t| t.handed_to.as_deref())).await?;
    let stop = match &agent {
        Some(agent) => stop_of(ctx, db, &place, &agent.id, thread.as_ref(), asked).await?,
        None => None,
    };
    let off = stop.as_ref().is_some_and(Stop::off);
    let waiting = match (asked.conversation_id.as_deref().filter(|_| agent.as_ref().is_some_and(|a| a.live)), &thread) {
        (None, _) => None,
        (_, Some(thread)) if thread.state == "person" => if off { None } else { taken_for_good(db, &place, thread, asked.person_at).await? },
        (Some(id), _) => match waiting_of(db, &place, id, asked.person_at).await? {
            None if !off && stop.as_ref().is_none_or(|s| s.code != "person") => left_of(db, &place, asked).await?,
            waiting => waiting,
        },
    };
    Ok(Answers { agent, stop, waiting })
}

const JOINED_THREADS: &str = "t.sub_account_id = $1 AND t.account_id = $2 AND (t.conversation_id = $3 OR (
    t.contact_id = (SELECT c.contact_id FROM conversations c WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3)
    AND EXISTS (SELECT 1 FROM conversations j JOIN messages m ON m.sub_account_id = $1 AND m.account_id = $2 AND m.id = j.last_message_id
                 WHERE j.sub_account_id = $1 AND j.account_id = $2 AND j.id = t.conversation_id AND m.conversation_id = $3)))";

pub(crate) async fn waiting_of(db: &Db, place: &Place, conversation_id: &str, person_at: Option<i64>) -> Result<Option<Waiting>, Error> {
    let threads = rows(
        db,
        &format!(
            "SELECT l.handoffs->-1 AS last, t.handed_back_at
               FROM ai_agent_threads t LEFT JOIN ai_agent_log l ON l.sub_account_id = t.sub_account_id AND l.account_id = t.account_id AND l.id = t.log_id
              WHERE {JOINED_THREADS} AND (t.conversation_id = $3 OR t.state <> 'person')"
        ),
        madops_base::params![&place.sub_account_id, &place.account_id, conversation_id],
    )
    .await?;
    let waits = threads.iter().filter_map(|t| {
        let last = t.value("last");
        let (at, why) = (last["at"].as_str().and_then(date_parse)?, last["why"].as_str()?);
        let over = [person_at, t.ms("handed_back_at")].into_iter().flatten().any(|since| since > at);
        (!over).then(|| Waiting { at, why: why.to_owned(), user_id: last["to"].as_str().filter(|to| *to != "person").map(str::to_owned) })
    });
    Ok(waits.max_by_key(|w| (!w.agent_failed(), w.at)))
}

pub(crate) async fn end_waits(db: &Db, place: &Place, conversation_id: &str, now: i64) -> Result<(), Error> {
    db.execute(
        &format!("UPDATE ai_agent_threads t SET handed_back_at = to_timestamp($4 / 1000.0) WHERE {JOINED_THREADS}"),
        madops_base::params![&place.sub_account_id, &place.account_id, conversation_id, now.to_string()],
    )
    .await?;
    Ok(())
}

pub(crate) async fn taken_for_good(db: &Db, place: &Place, thread: &ThreadRow, person_at: Option<i64>) -> Result<Option<Waiting>, Error> {
    let Some(last) = last_hand_over(db, place, thread).await?.filter(|l| l.get("why").is_none()) else { return Ok(None) };
    if [&thread.agent_id, &thread.handed_to].into_iter().flatten().any(|agent| last["to"] == agent.as_str()) {
        return Ok(None);
    }
    let since = [thread.last_agent_at, thread.handed_back_at, person_at].into_iter().flatten().max().unwrap_or(0);
    let at = last["at"].as_str().and_then(date_parse).filter(|at| *at >= since);
    Ok(at.map(|at| Waiting { at, why: String::new(), user_id: last["to"].as_str().filter(|to| *to != "person").map(str::to_owned) }))
}

pub(crate) async fn answers_since(ctx: &Ctx, channel: &str) -> Result<i64, Error> {
    let data = data_of(ctx.tools().call("channels.list", json!({ "channel": channel })).await?)?;
    let window = data["channels"][0]["replyWindowHours"].as_f64().map(|hours| (hours * 3_600_000.0) as i64);
    Ok(ctx.now() - window.map_or(STILL_ANSWERS_MS, |window| window.min(STILL_ANSWERS_MS)))
}

pub(crate) fn unanswered_in(entries: &[Value]) -> Option<&Value> {
    let last = last_inbound(entries)?;
    let answered = entries.iter().rev().take_while(|m| m["id"] != last["id"]).any(|m| by_person(m) || by_agent(m)) || talked_since(entries, last);
    Some(last).filter(|_| !answered)
}

pub(crate) struct Left<'a> {
    pub conversation_id: &'a str,
    pub contact_id: &'a str,
    pub message_id: &'a str,
    pub at: &'a str,
    pub channel: &'a str,
}

pub(crate) async fn leave(db: &Db, place: &Place, now: i64, left: Left<'_>) -> Result<(), Error> {
    db.execute(
        "INSERT INTO ai_agent_work (sub_account_id, account_id, id, kind, conversation_id, contact_id, message_id, data, due_at, done_at)
         VALUES ($1, $2, $3, 'reply', $4, $5, $6, jsonb_build_object('left', jsonb_build_object('at', $7::text, 'channel', $8::text)), to_timestamp($9 / 1000.0), now())
         ON CONFLICT (sub_account_id, kind, message_id) WHERE message_id IS NOT NULL
         DO UPDATE SET data = coalesce(ai_agent_work.data, '{}'::jsonb) || EXCLUDED.data, done_at = now()",
        madops_base::params![&place.sub_account_id, &place.account_id, new_id(), left.conversation_id, left.contact_id, left.message_id, left.at, left.channel, now.to_string()],
    )
    .await?;
    Ok(())
}

pub(crate) async fn settle_left(db: &Db, place: &Place, conversation_id: &str) -> Result<u64, Error> {
    let settled = db
        .execute(
            &format!("UPDATE ai_agent_work SET data = data - 'left' WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id IN (SELECT $3::uuid UNION SELECT t.conversation_id FROM ai_agent_threads t WHERE {JOINED_THREADS}) AND data ? 'left'"),
            madops_base::params![&place.sub_account_id, &place.account_id, conversation_id],
        )
        .await?;
    Ok(settled)
}

async fn left_of(db: &Db, place: &Place, asked: &Asked) -> Result<Option<Waiting>, Error> {
    let Some(message_id) = &asked.unanswered else { return Ok(None) };
    let left = one(
        db,
        "SELECT data->'left'->>'at' AS at FROM ai_agent_work WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'reply' AND message_id = $3 AND data ? 'left'",
        madops_base::params![&place.sub_account_id, &place.account_id, message_id],
    )
    .await?;
    Ok(left.and_then(|l| l.str("at")).and_then(|at| date_parse(&at)).map(|at| Waiting { at, why: String::new(), user_id: None }))
}

pub(crate) async fn last_hand_over(db: &Db, place: &Place, thread: &ThreadRow) -> Result<Option<Value>, Error> {
    let Some(log_id) = &thread.log_id else { return Ok(None) };
    let entry = one(db, "SELECT handoffs->-1 AS last FROM ai_agent_log WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", madops_base::params![&place.sub_account_id, &place.account_id, log_id]).await?;
    Ok(entry.map(|e| e.value("last")).filter(Value::is_object))
}

pub(crate) async fn stop_of(ctx: &Ctx, db: &Db, place: &Place, agent_id: &str, thread: Option<&ThreadRow>, asked: &Asked) -> Result<Option<Stop>, Error> {
    let stop = |code: &'static str, why: &str| Ok(Some(Stop { code, why: why.to_owned(), until: None }));
    let Some(live) = live_definition(db, place, agent_id).await?.filter(|l| l.version.is_some()) else { return stop("not-live", "The agent is not live.") };
    if let Some(why) = switched_off(ctx).await? {
        return stop("switched-off", &why);
    }
    if let Some(contact) = &asked.contact_id {
        let off = one(db, "SELECT off FROM ai_agent_contacts_off WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3", madops_base::params![&place.sub_account_id, &place.account_id, contact]).await?;
        if off.is_some_and(|o| o.bool("off") == Some(true)) {
            return stop("contact-off", "AI replies are off for this Contact.");
        }
    }
    if thread.is_some_and(|t| t.state == "goal") {
        return stop("person", "Its goal ended its part in this conversation.");
    }
    if thread.is_some_and(|t| t.state != "agent") {
        return stop("person", "A person took this conversation over.");
    }
    let suggests = live.def["mode"] == "suggest";
    if let Some(at) = asked.person_at.filter(|_| !suggests && person_since(asked.person_at, thread)) {
        match back_after(&live.def).map(|minutes| at + minutes * 60_000) {
            None if thread.is_some_and(|t| t.handed_back_at.or(t.last_agent_at).is_some()) => return stop("person", "A person replied here, so the agent stays out until someone hands it back."),
            Some(until) if until > ctx.now() => return Ok(Some(Stop { code: "person", why: "A person is answering here.".to_owned(), until: Some(until) })),
            _ => {}
        }
    }
    if let Some(channel) = &asked.channel {
        let by_chat = matches!(ctx.tenant.principal.kind, PrincipalKind::Visitor | PrincipalKind::Member);
        let stopped = consent_stops(ctx, asked.contact_id.as_deref().filter(|_| !by_chat), channel, asked.follow_up.as_deref(), asked.from.as_deref()).await?;
        if let Some(stopped) = stopped.filter(|s| s.code != "no-destination" && s.code != "unchecked") {
            return stop("opted-out", &stopped.why);
        }
    }
    if asked.follow_up.is_none() && (kept_for_closed(&asked.widget, ctx.now()) || stays_quiet(ctx, &live.def).await?) {
        return stop("hours", "It is outside the hours the agent answers in.");
    }
    if let Some(from) = asked.from.as_deref().filter(|_| asked.follow_up.is_none() && asked.channel.as_deref() == Some("live-chat"))
        && let Some((until, whose)) = busy_until(ctx, db, place, from).await?
    {
        return Ok(Some(Stop { code: "busy", why: format!("Too many messages came from {whose} within an hour."), until: Some(until) }));
    }
    if suggests {
        return stop("suggests", "The agent only suggests replies.");
    }
    if agent_cap(ctx, place, agent_id, false, None).await?.capped {
        return stop("cap", "The agent reached its daily cap.");
    }
    let gateway = &crate::state::ai_of(ctx)?.gateway;
    if gateway.can_pay(ctx, place, live.def["model"].as_str(), HELD_CALLS).await? { Ok(None) } else { stop("wallet", "The Wallet cannot pay for a reply.") }
}

async fn busy_until(ctx: &Ctx, db: &Db, place: &Place, from: &str) -> Result<Option<(i64, &'static str)>, Error> {
    let now = ctx.now();
    let last = one(
        db,
        "WITH strangers AS (
           SELECT v.handle FROM live_chat_visitors v
            WHERE v.sub_account_id = $1 AND v.account_id = $2
              AND v.opened_from = (SELECT o.opened_from FROM live_chat_visitors o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $4::uuid)
              AND NOT EXISTS (SELECT 1 FROM ai_agent_codes k WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.action ->> 'tool' = $5 AND k.action -> 'input' ->> 'visitor' = v.handle AND k.verified_at > to_timestamp($6 / 1000.0))
         ), answers AS (
           SELECT m.from_address AS handle, max(c.at) AS at FROM ai_calls c
             JOIN ai_agent_work w ON w.sub_account_id = $1 AND w.account_id = $2 AND w.id = CASE WHEN c.turn_id ~ '^[0-9a-f-]{36}$' THEN c.turn_id::uuid END
             JOIN messages m ON m.sub_account_id = $1 AND m.account_id = $2 AND m.id = w.message_id AND m.channel = 'live-chat'
            WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.at > to_timestamp($7 / 1000.0) AND c.agent_id IS NOT NULL AND NOT c.waived
            GROUP BY c.turn_id, m.from_address
         )
         SELECT (SELECT a.at FROM answers a WHERE a.handle = $3 ORDER BY a.at DESC OFFSET $8::int - 1 LIMIT 1) AS chat,
                (SELECT a.at FROM answers a WHERE $3 IN (SELECT handle FROM strangers) AND a.handle IN (SELECT handle FROM strangers) ORDER BY a.at DESC OFFSET $9::int - 1 LIMIT 1) AS address",
        madops_base::params![
            &place.sub_account_id,
            &place.account_id,
            from,
            from.strip_prefix("visitor-"),
            CODE_CHECK,
            (now - OWN_FOR_MS).to_string(),
            (now - HOUR_MS).to_string(),
            CHAT_ANSWERS_AN_HOUR.to_string(),
            ADDRESS_ANSWERS_AN_HOUR.to_string()
        ],
    )
    .await?;
    let full = |key: &str| last.as_ref().and_then(|l| l.ms(key)).map(|at| at + HOUR_MS);
    Ok([(full("chat"), "this chat"), (full("address"), "this chat's address")].into_iter().filter_map(|(until, whose)| Some((until?, whose))).max())
}

pub(crate) async fn conversation_asked(ctx: &Ctx, id: &str) -> Result<Asked, Error> {
    let conversation = match ctx.tools().call("conversations.get", json!({ "id": id, "markRead": false })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    asked_of(ctx, &conversation, &entries_of(ctx, id, ENTRIES_READ).await?).await
}

pub(crate) async fn asked_of(ctx: &Ctx, conversation: &Value, entries: &[Value]) -> Result<Asked, Error> {
    let accounts = accounts_of(ctx, conversation).await?;
    let widget = if conversation["channel"] == "live-chat" { widget_rules(ctx, accounts.first().map(String::as_str)).await?.unwrap_or(Value::Null) } else { Value::Null };
    let last = last_inbound(entries);
    let channel = last.and_then(|m| m["channel"].as_str()).or_else(|| conversation["channel"].as_str());
    Ok(Asked {
        conversation_id: conversation["id"].as_str().map(str::to_owned),
        contact_id: conversation["contactId"].as_str().map(str::to_owned),
        accounts,
        widget,
        person_at: last_person_at(entries),
        person_id: entries.iter().filter(|m| by_person(m)).max_by_key(|m| said_at(m)).filter(|m| m["author"]["kind"] == "user").and_then(|m| m["author"]["id"].as_str()).map(str::to_owned),
        channel: channel.map(str::to_owned),
        from: last.and_then(|m| m["from"].as_str()).map(str::to_owned),
        follow_up: None,
        unanswered: unanswered_in(entries).and_then(|m| m["id"].as_str()).map(str::to_owned),
        comment: last.is_some_and(|m| m["comment"].is_object()),
    })
}

pub(crate) async fn tell_people(ctx: &Ctx, conversation_id: &str, named: Option<&str>, team: bool, why: &str) -> Result<usize, Error> {
    let of = data_of(ctx.tools().call("conversations.hearers.get", json!({ "id": conversation_id, "userId": named, "team": team })).await?)?;
    let told = of["userIds"].as_array().map_or(0, Vec::len);
    if told == 0 || of["answered"] == true {
        return Ok(0);
    }
    let channel = of["channel"].as_str().unwrap_or_default();
    let place = if channel == "call" { "the phone".to_owned() } else { channel_words(channel) };
    let last = of["lastMessage"].as_str().filter(|m| !m.is_empty()).map(|m| format!("Last message: {m}"));
    let body = Some(why.to_owned()).filter(|w| !js_trim(w).is_empty()).into_iter().chain(last).collect::<Vec<_>>().join("\n");
    let name = of["name"].as_str().unwrap_or("A Contact");
    let title = if team { format!("Nobody has answered {name} on {place}") } else { format!("{name} needs a person on {place}") };
    let ask = json!({ "userIds": of["userIds"], "others": of["others"], "kind": "conversation.waiting", "title": title, "body": body, "recordId": conversation_id, "sms": true });
    data_of(ctx.tools().call("notifications.send", ask).await?)?;
    Ok(told)
}

pub(crate) fn someone_else(m: &Value) -> Option<String> {
    m["otherAddress"].as_str().map(str::to_lowercase)
}

pub(crate) fn thread_with(entries: Vec<Value>, message_id: Option<&str>) -> Vec<Value> {
    let asked = entries.iter().find(|m| message_id.is_some() && m["id"].as_str() == message_id).or_else(|| last_inbound(&entries));
    let other = asked.and_then(someone_else);
    entries.into_iter().filter(|m| someone_else(m) == other).collect()
}

pub(crate) fn from_customer(m: &Value) -> bool {
    m["direction"] == "inbound" && m["kind"] == "message"
}

pub(crate) fn last_inbound(entries: &[Value]) -> Option<&Value> {
    entries.iter().rfind(|m| from_customer(m))
}

pub(crate) async fn accounts_of(ctx: &Ctx, conversation: &Value) -> Result<Vec<String>, Error> {
    if let Some(id) = conversation["channelAccountId"].as_str() {
        return Ok(vec![id.to_owned()]);
    }
    if conversation["channel"] != "email" {
        return Ok(Vec::new());
    }
    let CallResult::Ok { data, .. } = ctx.tools().call("channel-accounts.list", json!({ "channel": "email" })).await? else { return Ok(Vec::new()) };
    Ok(data["channelAccounts"].as_array().into_iter().flatten().filter_map(|a| a["id"].as_str().map(str::to_owned)).collect())
}

pub(crate) async fn user_name(ctx: &Ctx, id: &str) -> Result<Option<String>, Error> {
    Ok(one(db_of(ctx)?, "SELECT name FROM users WHERE account_id = $1 AND id = $2", madops_base::params![&ctx.tenant.account_id, id]).await?.and_then(|u| u.str("name")))
}

async fn answering_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let text = |key: &str| input[key].as_str().map(str::to_owned);
    let asked = if matches!(ctx.tenant.principal.kind, PrincipalKind::Visitor | PrincipalKind::Member | PrincipalKind::Provider) || (!ctx.via.is_empty() && input["contactId"].is_string()) {
        if ctx.via.is_empty() {
            return Err(not_found().into());
        }
        Asked {
            conversation_id: text("conversationId"),
            contact_id: text("contactId"),
            accounts: input["channelAccountIds"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_owned)).collect(),
            widget: input["widget"].clone(),
            person_at: input["personAt"].as_str().and_then(date_parse),
            person_id: None,
            follow_up: None,
            unanswered: None,
            comment: false,
            channel: text("channel").or_else(|| text("chat").map(|_| "live-chat".to_owned())),
            from: text("chat"),
        }
    } else {
        match (text("conversationId"), text("channelAccountId")) {
            (Some(id), _) => conversation_asked(&ctx, &id).await?,
            (None, Some(account)) => Asked { widget: widget_rules(&ctx, Some(&account)).await?.unwrap_or(Value::Null), accounts: vec![account], ..Asked::default() },
            (None, None) => return Err(invalid("conversationId", "Say which conversation or Channel account.").into()),
        }
    };
    let found = answers_now(&ctx, &asked).await?;
    let person = match asked.person_id.filter(|_| found.stop.as_ref().is_some_and(|s| s.code == "person")) {
        Some(id) => user_name(&ctx, &id).await?,
        None => None,
    };
    let comment = asked.comment && found.stop.is_none() && found.waiting.is_none();
    Ok(json!({
        "answering": found.agent.is_some() && found.stop.is_none() && !comment,
        "agent": found.agent.map(|a| json!({ "id": a.id, "name": a.name })),
        "why": found.stop.as_ref().map(|s| s.code).or(comment.then_some("comment")),
        "backAt": found.stop.and_then(|s| s.until).map(iso_ms),
        "waitingSince": found.waiting.map(|w| iso_ms(w.at)),
        "person": person,
    }))
}

fn answering_get_tool() -> Tool {
    Tool {
        name: "live-ai-agents.answering.get",
        visitor: Some(VisitorEntry {
            turnstile: false,
            token: Arc::new(|_| None),
            host: false,
            portal_host: false,
            form_on: None,
            may_call: vec!["consent.check"],
            own_object: false,
            proves: None,
            allowed_hosts: None,
        }),
        title: "See whether an AI agent answers a conversation now",
        description: "Whether an AI agent would answer a conversation's next message now, or a new conversation on a Channel account (channelAccountId), and which agent. When it would not, why: it is not published (not-live), AI agents are switched off here (switched-off), a person has the conversation (person), who took it over or wrote in it, it only suggests replies (suggests), AI replies are off for the Contact (contact-off), messages to the Contact are stopped (opted-out), it is outside the hours it answers in (hours), it reached its daily cap (cap), the Wallet cannot pay for a reply (wallet), the Contact last wrote a comment under a post, which AI agents never answer (comment), or strangers in website chats had all its answers of an hour, 100 in one chat or 300 from one address (busy). A null agent: none is on the Channel account. waitingSince: when the agent asked for a person, while nobody has written since; it goes on answering until someone does. person: the name of who last wrote, while a person has the conversation. backAt: when the agent answers again by itself after a person wrote, or after such an hour; null while only conversations.handback gives it the conversation.",
        input: z::object([
            ("conversationId", z::uuid().optional()),
            ("channelAccountId", z::uuid().optional()),
            ("channelAccountIds", z::platform_field(z::array(z::uuid())).optional()),
            ("channel", z::platform_field(z::string()).optional()),
            ("contactId", z::platform_field(z::uuid()).optional()),
            ("personAt", z::platform_field(z::string()).optional()),
            ("chat", z::platform_field(z::string()).optional()),
            ("widget", z::platform_field(json_param(z::record(z::string(), z::any()))).optional()),
        ]),
        output: z::object([("answering", z::boolean()), ("agent", z::object([("id", z::uuid()), ("name", z::string())]).nullable()), ("why", z::enumeration(&WHYS).nullable()), ("backAt", z::string().nullable()), ("waitingSince", z::string().nullable()), ("person", z::string().nullable())]),
        scope: ToolScope::SubAccount,
        action_class: ActionClass::Read,
        permission: Permission { module: "conversations", action: RoleAction::View },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App, PrincipalKind::Provider, PrincipalKind::Visitor, PrincipalKind::Member],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A conversation, not setup.") },
        examples: vec![json!({ "conversationId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["conversations.get", "conversations.messages.list", "channel-accounts.get", "channel-accounts.list", "consent.check"],
        handler: handler(answering_get),
        ..Tool::default()
    }
}

async fn turns_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input["conversationId"].as_str().unwrap_or_default();
    let now = answers_now(&ctx, &conversation_asked(&ctx, id).await?).await?;
    let conversation = data_of(ctx.tools().call("conversations.get", json!({ "id": id, "markRead": false })).await?)?;
    let message_id = input["messageId"].as_str();
    let thread = thread_with(entries_of(&ctx, id, ENTRIES_READ).await?, message_id);
    let in_chat = |m: &Value| m["channel"] == "live-chat";
    let chat = thread.iter().find(|m| message_id.is_some() && m["id"].as_str() == message_id).filter(|_| conversation["contactVerified"] == false).map(in_chat);
    let since = message_id.map_or_else(Vec::new, |message_id| written_since(&thread, message_id));
    let (written, elsewhere): (Vec<&Value>, Vec<&Value>) = since.into_iter().partition(|m| chat.is_none_or(|chat| in_chat(m) == chat));
    let person = now.stop.is_some_and(|s| s.code == "person") || elsewhere.into_iter().any(by_person);
    Ok(json!({ "person": person, "written": written.into_iter().map(|m| m["body"].as_str().unwrap_or_default()).collect::<Vec<_>>() }))
}

fn turns_check_tool() -> Tool {
    Tool {
        name: "live-ai-agents.turns.check",
        title: "See what happened while a Live AI agent was thinking",
        description: "For the agent runner only, as the Live AI agent itself, before it acts or answers: whether a person has the conversation now, and what others of the business have written to the Contact since the message being answered.",
        input: z::object([("conversationId", z::uuid()), ("messageId", z::uuid().nullable())]),
        output: z::object([("person", z::boolean()), ("written", z::array(z::string()))]),
        scope: ToolScope::SubAccount,
        action_class: ActionClass::Read,
        permission: Permission { module: "conversations", action: RoleAction::View },
        principals: vec![PrincipalKind::LiveAiAgent],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A conversation, not setup.") },
        examples: vec![json!({ "conversationId": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "messageId": null })],
        includes: vec!["conversations.get", "conversations.messages.list", "channel-accounts.get", "channel-accounts.list", "consent.check"],
        handler: handler(turns_check),
        ..Tool::default()
    }
}

async fn conversations_takeover(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let conversation = match ctx.tools().call("conversations.get", json!({ "id": input["id"], "markRead": false })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => return Err(error.into()),
    };
    let conversation_id = conversation["id"].as_str().unwrap_or_default();
    let accounts = accounts_of(&ctx, &conversation).await?;
    let row = one(
        db,
        "SELECT state, agent_id, handed_to, version::text FROM ai_agent_threads WHERE sub_account_id = $1 AND account_id = $2 AND conversation_id = $3 FOR UPDATE",
        madops_base::params![&place.sub_account_id, &place.account_id, conversation_id],
    )
    .await?;
    let agent = agent_of(db, &place, &accounts, row.as_ref().and_then(|r| r.str("handed_to")).as_deref()).await?;
    let agent_id = agent.map(|a| a.id).or_else(|| row.as_ref().and_then(|r| r.str("agent_id")));
    let out = json!({ "conversationId": conversation_id, "agentId": agent_id });
    if agent_id.is_none() || row.as_ref().is_some_and(|r| r.string("state") == "person") {
        return Ok(kept(&ctx, out));
    }
    let was = row.as_ref().and_then(|r| r.str("version")).and_then(|v| v.parse::<i64>().ok());
    let version = was.unwrap_or(0) + 1;
    db.query(
        "INSERT INTO ai_agent_threads (sub_account_id, account_id, conversation_id, contact_id, channel_account_id, agent_id, state, version)
         VALUES ($1, $2, $3, $4, $5, $6, 'person', $7)
         ON CONFLICT (sub_account_id, account_id, conversation_id) DO UPDATE SET state = 'person', version = EXCLUDED.version",
        madops_base::params![&place.sub_account_id, &place.account_id, conversation_id, conversation["contactId"].as_str().unwrap_or_default(), conversation["channelAccountId"].as_str(), agent_id.clone(), version.to_string()],
    )
    .await?;
    keep_made(db, &place, conversation_id, None).await?;
    let before = json!({ "state": row.as_ref().map_or_else(|| "agent".to_owned(), |r| r.string("state")), "agentId": row.as_ref().map_or_else(|| agent_id.clone(), |r| r.str("agent_id")) });
    changed(&ctx, THREAD_KIND, conversation_id, Some((&before, was.unwrap_or(0))), (&json!({ "state": "person", "agentId": before["agentId"] }), version));
    Ok(out)
}

fn conversations_takeover_tool() -> Tool {
    Tool {
        name: "conversations.takeover",
        title: "Take a conversation over from its AI agent",
        description: "Takes a conversation over from the AI agent answering it: the agent stays out of it until someone hands it back (conversations.handback). Replying to the Contact keeps the agent out too, but only for the time its author chose (backAfterMinutes). With no agent on its Channel account it changes nothing.",
        input: z::object([("id", z::uuid())]),
        output: output(),
        scope: ToolScope::SubAccount,
        tables: vec!["ai_agent_threads", "ai_agent_work"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        permission: Permission { module: "conversations", action: RoleAction::Edit },
        principals: vec![PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App],
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A conversation, not setup.") },
        examples: vec![json!({ "id": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        includes: vec!["conversations.get", "channel-accounts.list"],
        handler: handler(conversations_takeover),
        ..Tool::default()
    }
}

fn output() -> Schema {
    z::object([("conversationId", z::uuid()), ("agentId", z::uuid().nullable())])
}

pub fn answers_tools() -> Vec<Tool> {
    vec![answering_get_tool(), turns_check_tool(), conversations_takeover_tool()]
}

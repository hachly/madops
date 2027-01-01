// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::collate::locale_compare;
use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::{db_of, place_of, place_zone, record_tool};
use madops_base::shared::wall_clock::date_of;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::deps::deps_of;
use crate::filter::filter_sql;
use crate::schemas::instant;
use crate::store::MODULE;
use crate::util::{get, ms, num, p, rows_of, text};
use crate::waiting::{ASK_SQL, REPLY_SQL, sla_channel};

const MAX_WAITS: usize = 20_000;

fn figures_schema(key: &'static str) -> z::Schema {
    z::object([
        ("waits", z::number().int().nonnegative()),
        ("answered", z::number().int().nonnegative()),
        ("breached", z::number().int().nonnegative()),
        ("medianSeconds", z::number().nonnegative().nullable()),
        (key, z::string()),
    ])
}

fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    Some(if sorted.len() % 2 == 1 { sorted[mid] } else { (sorted[mid - 1] + sorted[mid]) / 2.0 })
}

fn number(value: Option<f64>) -> Value {
    value.map_or(Value::Null, z::number_value)
}

struct Wait {
    asked_at: i64,
    channel: String,
    author: Option<(String, Option<String>)>,
    seconds: Option<f64>,
    late: bool,
    within: bool,
}

fn figures(key: &str, value: &str, list: &[&Wait]) -> Value {
    let times: Vec<f64> = list.iter().filter_map(|w| w.seconds).collect();
    let mut out = Map::new();
    out.insert(key.to_owned(), json!(value));
    out.insert("waits".into(), json!(list.len()));
    out.insert("answered".into(), json!(times.len()));
    out.insert("breached".into(), json!(list.iter().filter(|w| w.late).count()));
    out.insert("medianSeconds".into(), number(median(&times)));
    Value::Object(out)
}

fn group<'a>(waits: &'a [Wait], key: impl Fn(&Wait) -> String) -> Vec<(String, Vec<&'a Wait>)> {
    let mut out: Vec<(String, Vec<&Wait>)> = Vec::new();
    for w in waits {
        let k = key(w);
        match out.iter_mut().find(|(seen, _)| *seen == k) {
            Some((_, list)) => list.push(w),
            None => out.push((k, vec![w])),
        }
    }
    out
}

async fn report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps_of(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = deps.now();
    let to = input.get("to").and_then(Value::as_str).map_or_else(|| iso_ms(now), str::to_owned);
    let from = input.get("from").and_then(Value::as_str).map_or_else(|| iso_ms(date_parse(&to).unwrap_or(0) - 7 * 86_400_000), str::to_owned);
    let mut params: Vec<Param> = vec![p(place.sub_account_id.as_str()), p(place.account_id.as_str())];
    let where_ = filter_sql(&json!({}), &ctx, &place, &mut params, false).await?;
    params.push(p(from.as_str()));
    params.push(p(to.as_str()));
    let (from_p, to_p) = (format!("${}", params.len() - 1), format!("${}", params.len()));
    let (ask_sql, reply_sql): (&str, &str) = (&ASK_SQL, &REPLY_SQL);
    let found = rows_of(
        db,
        &format!(
            "WITH e AS (
           SELECT x.*, lag(x.asks) OVER (PARTITION BY x.conversation_id ORDER BY x.at, x.id) AS prev,
                  count(*) FILTER (WHERE x.replies)
                    OVER (PARTITION BY x.conversation_id ORDER BY x.at, NOT x.replies, x.id ROWS UNBOUNDED PRECEDING EXCLUDE CURRENT ROW) AS turn FROM (
           SELECT o.conversation_id, o.at, o.id, o.channel, coalesce({ask_sql}, false) AS asks, coalesce(({reply_sql}), false) AS replies,
                  coalesce(o.author_kind, CASE WHEN o.call ->> 'answeredBy' IS NOT NULL THEN 'user' END) AS author_kind, coalesce(o.author_id, o.call ->> 'answeredBy') AS author_id
             FROM messages o JOIN conversations c ON c.sub_account_id = o.sub_account_id AND c.account_id = o.account_id AND c.id = o.conversation_id
            WHERE {where_} AND o.at < {to_p}::timestamptz AND o.at >= {from_p}::timestamptz - interval '90 days'
           ) x WHERE x.asks OR x.replies
         ), starts AS (
           SELECT e.*, max(at) FILTER (WHERE replies) OVER turns AS answered_at,
                  max(author_kind) FILTER (WHERE replies) OVER turns AS answered_kind,
                  max(author_id::text) FILTER (WHERE replies) OVER turns AS answered_id
             FROM e WINDOW turns AS (PARTITION BY conversation_id, turn)
         )
         SELECT s.at AS asked_at, s.channel, s.answered_at, s.answered_kind AS author_kind, s.answered_id AS author_id,
                (SELECT coalesce((pol.conversation_channel_minutes ->> {})::int, pol.conversation_response_minutes)
                   FROM sla_policies pol WHERE pol.sub_account_id = $1 AND pol.account_id = $2 AND pol.deleted_at IS NULL) AS target
           FROM starts s
          WHERE s.asks AND s.prev IS NOT TRUE AND s.at >= {from_p}::timestamptz ORDER BY s.at LIMIT {}",
            sla_channel("s.channel"),
            MAX_WAITS + 1,
        ),
        &params,
    )
    .await?;
    let capped = found.len() > MAX_WAITS;
    let waits: Vec<Wait> = found
        .iter()
        .take(MAX_WAITS)
        .map(|w| {
            let asked_at = ms(w, "asked_at").unwrap_or(0);
            let seconds = ms(w, "answered_at").map(|answered| (answered - asked_at) as f64 / 1000.0);
            let limit = if get(w, "target").is_null() { None } else { Some(num(w, "target") * 60.0) };
            let late = limit.is_some_and(|limit| match seconds {
                Some(seconds) => seconds > limit,
                None => (now - asked_at) as f64 / 1000.0 > limit,
            });
            let within = matches!((limit, seconds), (Some(limit), Some(seconds)) if seconds <= limit);
            let author = text(w, "author_kind").map(|kind| (kind, text(w, "author_id")));
            Wait { asked_at, channel: text(w, "channel").unwrap_or_default(), author, seconds, late, within }
        })
        .collect();
    let times: Vec<f64> = waits.iter().filter_map(|w| w.seconds).collect();
    let policy = rows_of(
        db,
        "SELECT conversation_response_minutes AS minutes FROM sla_policies WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL",
        &[p(place.sub_account_id.as_str()), p(place.account_id.as_str())],
    )
    .await?;
    let mut by_responder: Vec<(String, String, Vec<f64>)> = group(&waits, |w| match &w.author {
        None => String::new(),
        Some((kind, id)) => format!("{kind}:{}", id.clone().unwrap_or_default()),
    })
    .into_iter()
    .filter(|(k, _)| !k.is_empty())
    .map(|(k, list)| {
        let mut parts = k.split(':');
        let author_kind = parts.next().unwrap_or("").to_owned();
        let author_id = parts.next().unwrap_or("").to_owned();
        (author_kind, author_id, list.iter().filter_map(|w| w.seconds).collect())
    })
    .collect();
    by_responder.sort_by(|a, b| b.2.len().cmp(&a.2.len()));
    let by_channel: Vec<Value> = group(&waits, |w| w.channel.clone()).iter().map(|(channel, list)| figures("channel", channel, list)).collect();
    let zone = place_zone(db, &place).await?;
    let mut days = group(&waits, |w| date_of(w.asked_at, &zone).into_string());
    days.sort_by(|a, b| locale_compare(&a.0, &b.0));
    let by_day: Vec<Value> = days.iter().map(|(day, list)| figures("day", day, list)).collect();
    Ok(json!({
        "from": from,
        "to": to,
        "targetMinutes": policy.first().map_or(Value::Null, |row| get(row, "minutes").clone()),
        "waits": waits.len(),
        "answered": times.len(),
        "stillWaiting": waits.len() - times.len(),
        "withinTarget": waits.iter().filter(|w| w.within).count(),
        "breached": waits.iter().filter(|w| w.late).count(),
        "medianSeconds": number(median(&times)),
        "averageSeconds": number(if times.is_empty() { None } else { Some(times.iter().sum::<f64>() / times.len() as f64) }),
        "byResponder": by_responder
            .into_iter()
            .map(|(author_kind, author_id, answered)| json!({ "authorKind": author_kind, "authorId": author_id, "answered": answered.len(), "medianSeconds": number(median(&answered)) }))
            .collect::<Vec<_>>(),
        "byChannel": by_channel,
        "byDay": by_day,
        "capped": capped,
    }))
}

pub fn tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "conversations.response-report",
        title: "Response times",
        description: "Use this to see how fast the team answers: each time a Contact wrote and waited in the period (from and to, the last 7 days by default), whether and how fast it was answered, against the SLA first-response target, with the median and average first response, by who answered, by Channel and by day in the business's time zone.",
        input: z::object([("from", instant().optional()), ("to", instant().optional())]),
        output: z::object([
            ("from", instant()),
            ("to", instant()),
            ("targetMinutes", z::number().int().positive().nullable()),
            ("waits", z::number().int().nonnegative()),
            ("answered", z::number().int().nonnegative()),
            ("stillWaiting", z::number().int().nonnegative()),
            ("withinTarget", z::number().int().nonnegative()),
            ("breached", z::number().int().nonnegative()),
            ("medianSeconds", z::number().nonnegative().nullable()),
            ("averageSeconds", z::number().nonnegative().nullable()),
            (
                "byResponder",
                z::array(z::object([
                    ("authorKind", z::string()),
                    ("authorId", z::string()),
                    ("answered", z::number().int().nonnegative()),
                    ("medianSeconds", z::number().nonnegative().nullable()),
                ])),
            ),
            ("byChannel", z::array(figures_schema("channel"))),
            ("byDay", z::array(figures_schema("day"))),
            ("capped", z::boolean()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(report),
        ..Tool::default()
    })]
}

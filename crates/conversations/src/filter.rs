// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::{Place, acting_user};
use serde_json::{Map, Value};

use crate::deps::deps_of;
use crate::store::{
    conversation_sight_from, message_sight_sql, synced_unread_from, unread_sql_from, visible_sql,
};
use crate::util::{get, num_of, one_of, placeholder, pv, rows_of, s};
use crate::waiting::{DUE_SOON_MINUTES_SQL, OVERDUE_MINUTES_SQL, WAITING_SINCE_SQL, beside_tickets, went};

pub struct Scope {
    pub where_: String,
    pub sight: String,
    pub live: String,
}

async fn scope_of(
    ctx: &Ctx,
    place: &Place,
    params: &mut Vec<Param>,
    trash: bool,
) -> Result<Scope, Error> {
    let live = visible_sql("c.contact_id", &ctx.visibility, params);
    let mut where_ = vec![
        "c.sub_account_id = $1".to_owned(),
        "c.account_id = $2".to_owned(),
        if trash {
            let now = placeholder(params, Param::from(iso_ms(deps_of(ctx)?.now())));
            format!("c.deleted_at > {now}::timestamptz - tenancy.trash_time()")
        } else {
            "c.deleted_at IS NULL".to_owned()
        },
        live.clone(),
    ];
    let sight = message_sight_sql(ctx, place, params).await?;
    where_.push(conversation_sight_from(&sight));
    Ok(Scope {
        where_: where_.join(" AND "),
        sight,
        live,
    })
}

fn given<'a>(filter: &'a Value, key: &str) -> Option<&'a Value> {
    filter.get(key)
}

fn matches(filter: &Value, ctx: &Ctx, params: &mut Vec<Param>, sight: &str) -> String {
    let mut where_: Vec<String> = Vec::new();
    if let Some(v) = given(filter, "contactId") {
        where_.push(format!("c.contact_id = {}", placeholder(params, pv(v))));
    }
    if let Some(v) = given(filter, "unread") {
        where_.push(if v.as_bool() == Some(true) {
            unread_sql_from(sight)
        } else {
            format!("NOT {}", unread_sql_from(sight))
        });
    }
    if let Some(v) = given(filter, "channel") {
        where_.push(format!("c.channel = {}", placeholder(params, pv(v))));
    }
    if let Some(v) = given(filter, "channelAccountId") {
        where_.push(format!(
            "c.channel_account_id = {}",
            placeholder(params, pv(v))
        ));
    }
    if let Some(v) = given(filter, "assignee") {
        let owner = "SELECT 1 FROM record_state rs WHERE rs.sub_account_id = c.sub_account_id AND rs.account_id = c.account_id AND rs.record_id = c.contact_id AND rs.owner_id";
        if v.as_str() == Some("nobody") {
            where_.push(format!("c.assignee_id IS NULL AND NOT EXISTS ({owner} IS NOT NULL)"));
        } else {
            let who = if v.as_str() == Some("me") {
                acting_user(&ctx.tenant)
            } else {
                v.as_str().map(str::to_owned)
            };
            match who {
                Some(who)
                    if madops_base::z::uuid()
                        .parse(&Value::String(who.clone()))
                        .is_ok() =>
                {
                    let who = placeholder(params, Param::from(who));
                    where_.push(format!("(c.assignee_id = {who} OR (c.assignee_id IS NULL AND EXISTS ({owner} = {who})))"))
                }
                _ => where_.push("FALSE".to_owned()),
            }
        }
    }
    match given(filter, "status") {
        Some(v) => where_.push(format!("c.status = {}", placeholder(params, pv(v)))),
        None if given(filter, "includeSpam").is_some() => where_.push("TRUE".to_owned()),
        None => where_.push("c.status <> 'spam'".to_owned()),
    }
    if let Some(v) = given(filter, "starred") {
        where_.push(format!("c.starred = {}", placeholder(params, pv(v))));
    }
    if let Some(v) = given(filter, "openTicket") {
        let open = "EXISTS (SELECT 1 FROM tickets t JOIN records tr ON tr.sub_account_id = t.sub_account_id AND tr.account_id = t.account_id AND tr.id = t.id
      WHERE t.sub_account_id = c.sub_account_id AND t.account_id = c.account_id AND t.conversation_id = c.id AND t.status IN ('open', 'waiting') AND tr.deleted_at IS NULL)";
        where_.push(if v.as_bool() == Some(true) {
            open.to_owned()
        } else {
            format!("NOT {open}")
        });
    }
    if let Some(Value::Array(tags)) = given(filter, "tags") {
        for tag in tags {
            let at = placeholder(params, pv(tag));
            where_.push(format!(
                "EXISTS (SELECT 1 FROM record_tags rt JOIN tags tg ON tg.sub_account_id = rt.sub_account_id AND tg.account_id = rt.account_id AND tg.id = rt.tag_id
      WHERE rt.sub_account_id = c.sub_account_id AND rt.account_id = c.account_id AND rt.record_id = c.contact_id AND tg.id = (SELECT public.tag_called($1, $2, {at})))"
            ));
        }
    }
    if let Some(v) = given(filter, "followed") {
        let follows = match acting_user(&ctx.tenant) {
            None => "FALSE".to_owned(),
            Some(me) => format!(
                "EXISTS (SELECT 1 FROM record_followers ff WHERE ff.sub_account_id = c.sub_account_id AND ff.account_id = c.account_id AND ff.record_id = c.contact_id AND ff.user_id = {})",
                placeholder(params, Param::from(me))
            ),
        };
        where_.push(if v.as_bool() == Some(true) {
            follows
        } else {
            format!("NOT {follows}")
        });
    }
    if let Some(v) = given(filter, "sla") {
        let waiting = format!("({})", &*WAITING_SINCE_SQL);
        if v.as_str() == Some("waiting") {
            where_.push(format!("{waiting} IS NOT NULL"));
        } else {
            let now = format!(
                "{}::timestamptz",
                placeholder(params, Param::from(iso_ms(ctx.now())))
            );
            let overdue = format!(
                "{waiting} <= {now} - make_interval(mins => {})",
                &*OVERDUE_MINUTES_SQL
            );
            where_.push(if v.as_str() == Some("overdue") {
                overdue
            } else {
                format!("{waiting} <= {now} - make_interval(mins => {}) AND NOT coalesce({overdue}, false)", &*DUE_SOON_MINUTES_SQL)
            });
        }
    }
    if let Some(v) = given(filter, "lastDirection") {
        where_.push(format!(
            "(SELECT m.direction FROM messages m WHERE m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id AND m.conversation_id = c.id
      AND m.direction <> 'internal' AND {} AND coalesce(m.author_kind, '') <> 'live-chat' AND NOT {} ORDER BY m.at DESC, m.id DESC LIMIT 1) = {}",
            went("m"),
            beside_tickets("m"),
            placeholder(params, pv(v))
        ));
    }
    if let Some(v) = given(filter, "lastActivityAfter") {
        where_.push(format!(
            "c.last_activity_at > {}",
            placeholder(params, pv(v))
        ));
    }
    if let Some(v) = given(filter, "lastActivityBefore") {
        where_.push(format!(
            "c.last_activity_at < {}",
            placeholder(params, pv(v))
        ));
    }
    where_.join(" AND ")
}

pub async fn filter_sql(
    filter: &Value,
    ctx: &Ctx,
    place: &Place,
    params: &mut Vec<Param>,
    trash: bool,
) -> Result<String, Error> {
    let scope = scope_of(ctx, place, params, trash).await?;
    let matched = matches(filter, ctx, params, &scope.sight);
    Ok(format!("{} AND {matched}", scope.where_))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    pub count: f64,
    pub unread: f64,
}

#[derive(Clone, Debug, Default)]
pub struct InboxTotals {
    pub count: f64,
    pub unread: f64,
    pub by_status: HashMap<String, Counts>,
}

fn without(filter: &Value, key: &str) -> Value {
    let mut map: Map<String, Value> = filter.as_object().cloned().unwrap_or_default();
    map.remove(key);
    Value::Object(map)
}

fn filter_is_empty(filter: &Value) -> bool {
    filter.as_object().is_none_or(|m| {
        m.values()
            .all(|v| matches!(v, Value::Array(a) if a.is_empty()))
    })
}

fn counts_for(totals: &InboxTotals, filter: &Value) -> Option<Counts> {
    let status = filter.get("status");
    let rest = without(filter, "status");
    if status.and_then(Value::as_str) == Some("spam") || !filter_is_empty(&rest) {
        return None;
    }
    match status.and_then(Value::as_str) {
        None => Some(Counts {
            count: totals.count,
            unread: totals.unread,
        }),
        Some(status) => Some(totals.by_status.get(status).copied().unwrap_or_default()),
    }
}

pub fn page_count(totals: &InboxTotals, filter: &Value) -> Option<f64> {
    let unread = filter.get("unread");
    let part = counts_for(totals, &without(filter, "unread"))?;
    Some(match unread.and_then(Value::as_bool) {
        None => part.count,
        Some(true) => part.unread,
        Some(false) => part.count - part.unread,
    })
}

pub async fn unread_counts(
    db: &Db,
    place: &Place,
    ctx: &Ctx,
    filters: &[Value],
    mut totals: Option<InboxTotals>,
) -> Result<Vec<f64>, Error> {
    let mut counts = vec![0.0; filters.len()];
    let mut pending: Vec<(usize, Value)> = Vec::new();
    for (index, filter) in filters.iter().enumerate() {
        if filter.get("unread").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let rest = without(filter, "unread");
        if totals.is_none() && filter_is_empty(&rest) {
            totals = Some(inbox_totals(db, place, ctx).await?);
        }
        match totals.as_ref().and_then(|t| counts_for(t, &rest)) {
            Some(part) => counts[index] = part.unread,
            None => pending.push((index, rest)),
        }
    }
    if pending.is_empty() {
        return Ok(counts);
    }
    let mut start = 0;
    while start < pending.len() {
        let mut params: Vec<Param> = vec![
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
        ];
        let scope = scope_of(ctx, place, &mut params, false).await?;
        let mut batch: Vec<(usize, String)> = Vec::new();
        for (index, filter) in pending.iter().skip(start).take(32) {
            let tags = filter
                .get("tags")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if !batch.is_empty() && params.len() + tags > 8_000 {
                break;
            }
            batch.push((*index, matches(filter, ctx, &mut params, &scope.sight)));
        }
        let synced = synced_unread_from(&scope.sight);
        let single = if batch.len() == 1 {
            batch.first()
        } else {
            None
        };
        let select = match single {
            Some(_) => "count(*) AS n0".to_owned(),
            None => batch
                .iter()
                .enumerate()
                .map(|(i, (_, condition))| format!("count(*) FILTER (WHERE {condition}) AS n{i}"))
                .collect::<Vec<_>>()
                .join(", "),
        };
        let where_ = &scope.where_;
        let sql = format!(
            "SELECT {select}
         FROM (SELECT c.* FROM conversations c WHERE {where_} AND c.unread_count > 0
               UNION ALL
               SELECT c.* FROM conversations c WHERE {where_} AND c.unread_count = 0 AND c.id IN ({synced})) c
         {}",
            single.map_or_else(String::new, |(_, condition)| format!("WHERE {condition}"))
        );
        let row = one_of(db, &sql, &params).await?;
        for (i, (index, _)) in batch.iter().enumerate() {
            counts[*index] = row
                .as_ref()
                .map_or(0.0, |r| num_of(get(r, &format!("n{i}"))));
        }
        start += batch.len();
    }
    Ok(counts)
}

pub async fn inbox_totals(db: &Db, place: &Place, ctx: &Ctx) -> Result<InboxTotals, Error> {
    let mut params: Vec<Param> = vec![
        Param::from(place.sub_account_id.as_str()),
        Param::from(place.account_id.as_str()),
    ];
    let scope = scope_of(ctx, place, &mut params, false).await?;
    let where_ = format!("{} AND c.status <> 'spam'", scope.where_);
    let shown = "c.deleted_at IS NULL AND c.status <> 'spam' AND c.last_message_id IS NOT NULL";
    let unread = unread_sql_from(&scope.sight);
    let query = if ctx.visibility.only_assigned {
        format!(
            "SELECT c.status, count(*) AS shown, count(*) FILTER (WHERE {unread}) AS unread
       FROM conversations c WHERE {where_} GROUP BY c.status"
        )
    } else {
        format!(
            "SELECT status, sum(shown) AS shown, sum(unread) AS unread FROM (
         SELECT n.status, n.shown, n.unread FROM conversation_counts n WHERE n.sub_account_id = $1 AND n.account_id = $2
         UNION ALL
         SELECT c.status, -count(*), -count(*) FILTER (WHERE c.unread_count > 0)
         FROM records vr JOIN conversations c ON c.sub_account_id = vr.sub_account_id AND c.account_id = vr.account_id AND c.contact_id = vr.id
         WHERE vr.sub_account_id = $1 AND vr.account_id = $2 AND vr.deleted_at IS NOT NULL AND {shown} GROUP BY c.status
         UNION ALL
         SELECT c.status, 0, count(*)
         FROM (SELECT DISTINCT s0.conversation_id FROM ({}) s0) s
         JOIN conversations c ON c.sub_account_id = $1 AND c.account_id = $2 AND c.id = s.conversation_id
         WHERE {shown} AND c.unread_count = 0 AND {} GROUP BY c.status
         UNION ALL
         SELECT c.status, count(*), count(*) FILTER (WHERE {unread})
         FROM conversations c WHERE {where_} AND c.last_message_id IS NULL GROUP BY c.status
       ) totals GROUP BY status",
            synced_unread_from(&scope.sight),
            scope.live
        )
    };
    let mut totals = InboxTotals::default();
    for row in rows_of(db, &query, &params).await? {
        let part = Counts {
            count: num_of(get(&row, "shown")),
            unread: num_of(get(&row, "unread")),
        };
        totals.by_status.insert(s(&row, "status"), part);
        totals.count += part.count;
        totals.unread += part.unread;
    }
    Ok(totals)
}

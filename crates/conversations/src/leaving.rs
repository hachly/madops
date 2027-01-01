// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::state::{SaveOptions, StateChange, find_records, lock_records, record_lines, save_states};
use madops_base::record::{Given, GiveTo, Holding, Leaving, Place, db_of, users_who_may};
use madops_base::tool::RoleAction;
use serde_json::{Map, json};

use crate::objects::{CONVERSATION, MANUAL_ACTION, ObjectSpec, log_object};
use crate::store::MODULE;
use crate::tickets::{TICKET_KIND, defs_loader, log_ticket, ticket_row, write_ticket};
use crate::tools::tickets::last_heard;
use crate::util::{Row, get, id_of, p, place_params, rows_of, s, strings, text};

const AT_ONCE: usize = 500;

pub struct Assigned {
    kind: &'static str,
    table: &'static str,
    live: &'static str,
    spec: Option<&'static ObjectSpec>,
}

pub static CONVERSATIONS: Assigned = Assigned { kind: CONVERSATION.kind, table: CONVERSATION.table, live: "deleted_at IS NULL AND status <> 'spam'", spec: Some(&CONVERSATION) };
pub static MANUAL_ACTIONS: Assigned = Assigned { kind: MANUAL_ACTION.kind, table: MANUAL_ACTION.table, live: "deleted_at IS NULL AND status = 'pending'", spec: Some(&MANUAL_ACTION) };
pub static TICKETS: Assigned = Assigned {
    kind: TICKET_KIND,
    table: "tickets",
    live: "status IN ('open', 'waiting') AND EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = tickets.sub_account_id AND r.account_id = tickets.account_id AND r.id = tickets.id AND r.deleted_at IS NULL)",
    spec: None,
};

async fn held(what: &Assigned, db: Db, account_id: String, user_ids: Vec<String>) -> Result<Vec<Holding>, Error> {
    let found = db
        .query(
            &format!(
                "SELECT assignee_id::text AS user_id, sub_account_id::text AS sub, count(*) AS n FROM {}
      WHERE account_id = $1 AND sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AND assignee_id = ANY ($2::uuid[]) AND {} GROUP BY 1, 2",
                what.table, what.live
            ),
            &[p(account_id.as_str()), Param::array(&user_ids)],
        )
        .await?;
    Ok(found.iter().map(|r| Holding { user_id: r.string("user_id"), sub_account_id: r.string("sub"), kind: what.kind.to_owned(), count: r.i64("n").unwrap_or(0) }).collect())
}

async fn give(what: &Assigned, ctx: Ctx, place: Place, mut to: GiveTo) -> Result<Given, Error> {
    let db = db_of(&ctx)?;
    let may = users_who_may(db, &place.account_id, Some(&place.sub_account_id), MODULE, RoleAction::View).await?;
    to.to.retain(|id| may.contains(id));
    let mine = |columns: &str, more: &str| format!("SELECT {columns} FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND assignee_id = $3 AND {} {more}", what.table, what.live);
    let mut params = place_params(&place);
    params.push(p(to.from.as_str()));
    let all = rows_of(db, &mine("id, contact_id", "ORDER BY id"), &params).await?;
    let mut given = Given::default();
    let mut turn = 0;
    for some in all.chunks(AT_ONCE) {
        let contacts = |rows: &[Row]| rows.iter().map(|row| s(row, "contact_id")).collect::<Vec<_>>();
        lock_records(db, &place, &contacts(some)).await?;
        let mut these = params.clone();
        these.push(Param::array(&some.iter().map(id_of).collect::<Vec<_>>()));
        let before = rows_of(db, &mine("*", "AND id = ANY ($4::uuid[]) ORDER BY id FOR UPDATE"), &these).await?;
        let found = find_records(db, &place, &contacts(&before), true).await?;
        let mut follows: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut new = Vec::new();
        for row in &before {
            let contact = found.get(&s(row, "contact_id"));
            let owner = contact.and_then(|c| c.owner_id.clone()).filter(|id| to.to.contains(id));
            let next = owner.or_else(|| to.next(&mut turn));
            if let (Some(contact), Some(next)) = (contact, &next) {
                let ids = follows.entry(contact.id.clone()).or_insert_with(|| contact.follower_ids.clone());
                if contact.owner_id.as_ref() != Some(next) && !ids.contains(next) {
                    ids.push(next.clone());
                }
            }
            given.add(next.as_deref(), what.kind);
            new.push(next.unwrap_or_default());
        }
        let changes: Vec<StateChange> = follows
            .into_iter()
            .filter_map(|(id, mut ids)| {
                let record = found.get(&id)?.clone();
                let mut next = record.shared();
                ids.sort();
                next.follower_ids = ids;
                Some(StateChange { record, next })
            })
            .collect();
        let loader = defs_loader(db, &place);
        record_lines(&ctx, &save_states(db, &place, &changes, &loader, SaveOptions::default()).await?, None);
        match what.spec {
            Some(spec) => reassign(&ctx, db, &place, spec, &before, &new).await?,
            None => {
                for (row, next) in before.iter().zip(&new) {
                    reassign_ticket(&ctx, db, &place, &id_of(row), next).await?;
                }
            }
        }
    }
    Ok(given)
}

async fn reassign(ctx: &Ctx, db: &Db, place: &Place, spec: &ObjectSpec, before: &[Row], new: &[String]) -> Result<(), Error> {
    let mut set = place_params(place);
    set.extend([Param::array(&before.iter().map(id_of).collect::<Vec<_>>()), Param::array(new)]);
    let after = rows_of(
        db,
        &format!(
            "UPDATE {} c SET assignee_id = NULLIF(g.user_id, '')::uuid, version = c.version + 1 FROM unnest($3::uuid[], $4::text[]) AS g(id, user_id)
      WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = g.id RETURNING c.*",
            spec.table
        ),
        &set,
    )
    .await?;
    let after: HashMap<String, Row> = after.into_iter().map(|row| (id_of(&row), row)).collect();
    for row in before {
        if let Some(now) = after.get(&id_of(row)) {
            log_object(ctx, spec, Some(row), now);
        }
    }
    Ok(())
}

async fn reassign_ticket(ctx: &Ctx, db: &Db, place: &Place, id: &str, to: &str) -> Result<(), Error> {
    let Some(before) = ticket_row(db, place, id, true).await? else { return Ok(()) };
    let mut set = Map::from_iter([("assigneeId".to_owned(), json!(Some(to).filter(|id| !id.is_empty())))]);
    let mut shared = strings(get(&before, "mailbox_ids"));
    let through = last_heard(ctx, place, &s(&before, "conversation_id")).await?.and_then(|l| text(&l, "mailbox_id"));
    if let Some(mailbox) = through.filter(|m| !to.is_empty() && !shared.contains(m)) {
        shared.push(mailbox);
        set.insert("mailboxIds".into(), json!(shared));
    }
    let after = write_ticket(db, place, id, &set, None, None, None).await?;
    log_ticket(ctx, Some(&before), &after, None);
    Ok(())
}

pub fn leaving(what: &'static Assigned) -> Leaving {
    Leaving {
        held: Arc::new(move |db, account_id, users| Box::pin(held(what, db, account_id, users))),
        give: Arc::new(move |ctx, place, to| Box::pin(give(what, ctx, place, to))),
    }
}

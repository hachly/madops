// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::JsonObject;
use madops_base::record::{
    Given, GiveTo, Holding, Leaving, Place, db_of, find_records, rows, state_of, text,
};
use serde_json::{Value, json};

use crate::objects::{SERIES, load_objects, save_object, state_of_object};
use crate::store::{TASK, TASK_SPEC, load_typed, pick, save_record, strs};
use crate::tools::tasks::live_tasks;

async fn held(db: Db, account_id: String, user_ids: Vec<String>) -> Result<Vec<Holding>, Error> {
    let found = rows(
        &db,
        "SELECT u::text AS user_id, t.sub_account_id::text AS sub, count(*) AS n
       FROM tasks t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.account_id = t.account_id AND r.id = t.id, unnest(t.assignee_ids) AS u
      WHERE t.account_id = $1 AND t.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])
        AND NOT t.done AND r.deleted_at IS NULL AND t.assignee_ids && $2::uuid[] AND u = ANY ($2::uuid[]) GROUP BY 1, 2",
        &[text(&account_id), Param::array(&user_ids)],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| Holding {
            user_id: r.string("user_id"),
            sub_account_id: r.string("sub"),
            kind: TASK.to_owned(),
            count: r.i64("n").unwrap_or(0),
        })
        .collect())
}

fn replaced(assignees: &[String], from: &str, new: Option<&String>) -> Value {
    let mut out: Vec<&String> = assignees.iter().filter(|id| *id != from).collect();
    if let Some(new) = new.filter(|new| !out.contains(new)) {
        out.insert(0, new);
    }
    json!(out)
}

async fn next_for(
    db: &Db,
    place: &Place,
    to: &GiveTo,
    about: &[String],
    turn: &mut usize,
) -> Result<Option<String>, Error> {
    if to.to.is_empty() {
        return Ok(None);
    }
    let found = find_records(db, place, about, false).await?;
    let owner = about
        .iter()
        .filter_map(|id| found.get(id)?.owner_id.clone())
        .find(|id| to.to.contains(id));
    Ok(owner.or_else(|| to.next(turn)))
}

async fn give(ctx: Ctx, place: Place, to: GiveTo) -> Result<Given, Error> {
    let db = db_of(&ctx)?;
    let mut given = Given::default();
    let mut turn = 0;
    let ids = live_tasks(
        db,
        &place,
        "NOT t.done AND $3::uuid = ANY (t.assignee_ids)",
        vec![text(&to.from)],
    )
    .await?;
    let records = find_records(db, &place, &ids, true).await?;
    let typed = load_typed(db, &place, TASK, &ids, true).await?;
    for id in &ids {
        let (Some(record), Some(row)) = (records.get(id), typed.get(id)) else {
            continue;
        };
        let new = next_for(db, &place, &to, &strs(&row.typed, "recordIds"), &mut turn).await?;
        let mut next: JsonObject = pick(&TASK_SPEC, &row.typed);
        next.insert(
            "assigneeIds".into(),
            replaced(&strs(&row.typed, "assigneeIds"), &to.from, new.as_ref()),
        );
        let shared = state_of(&record.shared());
        save_record(&ctx, db, &place, TASK, (record, &row.typed), &next, shared).await?;
        given.add(new.as_deref(), TASK);
    }
    let mine = "deleted_at IS NULL AND $3::uuid = ANY (assignee_ids)";
    for series in load_objects(db, &place, &SERIES, mine, vec![text(&to.from)], true).await? {
        let new = next_for(db, &place, &to, &strs(&series.state, "recordIds"), &mut turn).await?;
        let mut next = state_of_object(&SERIES, &series.state);
        next.insert(
            "assigneeIds".into(),
            replaced(&strs(&series.state, "assigneeIds"), &to.from, new.as_ref()),
        );
        save_object(&ctx, db, &place, &SERIES, &series, &next).await?;
    }
    Ok(given)
}

pub fn leaving() -> Leaving {
    Leaving {
        held: Arc::new(|db, account_id, users| Box::pin(held(db, account_id, users))),
        give: Arc::new(|ctx, place, to| Box::pin(give(ctx, place, to))),
    }
}

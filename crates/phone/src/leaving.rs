// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::hooks::{GiveTo, Given, Holding, Leaving};
use madops_base::record::{Place, db_of};
use serde_json::{Value, json};

use crate::numbers::NUMBER;
use crate::store::{LoadOptions, Obj, SaveOptions, line_kind, list, load, save, where_of};

const NAMING: [&str; 5] = ["routing", "userIds", "live", "draft", "ring"];

async fn held(db: Db, account_id: String, user_ids: Vec<String>) -> Result<Vec<Holding>, Error> {
    let found = db
        .query(
            "SELECT u AS user_id, n.sub_account_id::text AS sub, count(DISTINCT n.id) AS n
       FROM phone.objects n LEFT JOIN phone.objects m ON m.account_id = n.account_id AND m.sub_account_id = n.sub_account_id AND m.kind = 'ivr' AND m.data ->> 'numberId' = n.id::text AND m.deleted_at IS NULL,
            unnest($2::text[]) AS u
      WHERE n.account_id = $1 AND n.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AND n.kind = 'number' AND n.deleted_at IS NULL
        AND position(u IN concat(n.data ->> 'routing', n.data ->> 'userIds', m.data ->> 'live', m.data ->> 'draft')) > 0 GROUP BY 1, 2",
            &[Param::from(account_id.as_str()), Param::array(&user_ids)],
        )
        .await?;
    Ok(found.iter().map(|r| Holding { user_id: r.string("user_id"), sub_account_id: r.string("sub"), kind: line_kind(NUMBER), count: r.i64("n").unwrap_or(0) }).collect())
}

fn replaced(value: &Value, from: &str, new: &str) -> Value {
    match value {
        Value::String(id) if id == from => json!(new),
        Value::Array(items) => {
            let mut out: Vec<Value> = Vec::new();
            for item in items {
                let next = replaced(item, from, new);
                if !(next == json!(new) && out.contains(&next)) {
                    out.push(next);
                }
            }
            Value::Array(out)
        }
        Value::Object(map) => Value::Object(map.iter().map(|(key, item)| (key.clone(), replaced(item, from, new))).collect()),
        other => other.clone(),
    }
}

async fn give_one(ctx: &Ctx, db: &Db, place: &Place, obj: &Obj, from: &str, new: &str) -> Result<bool, Error> {
    let Some(obj) = load(db, &where_of(place), &obj.kind, &obj.id, LoadOptions { lock: true, trash: false }).await? else { return Ok(false) };
    let mut data = obj.data.clone();
    for key in NAMING {
        if let Some(value) = data.get_mut(key) {
            *value = replaced(value, from, new);
        }
    }
    let changed = data != obj.data;
    if changed {
        save(ctx, db, &obj, &data, SaveOptions::default()).await?;
    }
    Ok(changed)
}

async fn give(ctx: Ctx, place: Place, to: GiveTo) -> Result<Given, Error> {
    let db = db_of(&ctx)?;
    let where_ = where_of(&place);
    let mut given = Given::default();
    if to.to.is_empty() {
        return Ok(given);
    }
    let mut turn = 0;
    let mut pooled: HashMap<String, String> = HashMap::new();
    for pool in list(db, &where_, "pool", false).await? {
        let Some(new) = to.next(&mut turn) else { continue };
        if give_one(&ctx, db, &place, &pool, &to.from, &new).await? {
            let ids = pool.data.get("numberIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
            pooled.extend(ids.map(|id| (id.to_owned(), new.clone())));
        } else {
            turn -= 1;
        }
    }
    let menus = list(db, &where_, "ivr", false).await?;
    for number in list(db, &where_, NUMBER, false).await? {
        let Some(new) = pooled.get(&number.id).cloned().or_else(|| to.next(&mut turn)) else { continue };
        let mut changed = give_one(&ctx, db, &place, &number, &to.from, &new).await?;
        for menu in menus.iter().filter(|m| m.data.get("numberId").and_then(Value::as_str) == Some(number.id.as_str())) {
            changed |= give_one(&ctx, db, &place, menu, &to.from, &new).await?;
        }
        if changed {
            given.add(Some(&new), &line_kind(NUMBER));
        } else if !pooled.contains_key(&number.id) {
            turn -= 1;
        }
    }
    Ok(given)
}

pub fn leaving() -> Leaving {
    Leaving { held: Arc::new(|db, account_id, users| Box::pin(held(db, account_id, users))), give: Arc::new(|ctx, place, to| Box::pin(give(ctx, place, to))) }
}

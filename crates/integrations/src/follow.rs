// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Row};
use madops_base::error::Error;
use madops_base::json::JsonObject;
use madops_base::params;
use madops_base::record::{ID, Place, db_of, json_object, one};
use madops_base::z::{self, Schema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::hub::Hub;
use crate::provider::{Followed, Thing};

const COLUMNS: &str = "id, connection_id, place, link, posted_at, record_kind, record_id, outside_id, number, state_id, state, state_kind, state_at, gone";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Follower {
    pub kind: String,
    pub id: String,
}

pub fn schema(key: &'static str, place: Schema) -> Schema {
    z::object([
        ("id", ID.clone()),
        ("connectionId", ID.clone()),
        ("recordId", ID.clone()),
        (key, place),
        ("number", z::string()),
        ("link", z::string()),
        ("status", z::string()),
        ("statusKind", z::string()),
        ("deleted", z::boolean()),
        ("postedAt", z::bounded_offset_instant()),
    ])
}

fn out(hub: &Hub, row: &Row) -> Value {
    json!({
        "id": row.value("id"),
        "connectionId": row.value("connection_id"),
        "recordId": row.value("record_id"),
        hub.about.places.key: row.value("place"),
        "number": row.value("number"),
        "link": row.value("link"),
        "status": row.value("state"),
        "statusKind": row.value("state_kind"),
        "deleted": row.value("gone"),
        "postedAt": row.value("posted_at"),
    })
}

pub fn made(hub: &Hub, row: &Row) -> Value {
    json!({
        hub.about.places.key: row.value("place"),
        "link": row.value("link"),
        "postedAt": row.value("posted_at"),
        "number": row.value("number"),
        "status": row.value("state"),
        "statusKind": row.value("state_kind"),
    })
}

pub struct Already {
    pub live: Option<Row>,
    pub gone: usize,
}

pub async fn already(db: &Db, place: &Place, connection: &str, record: &str) -> Result<Already, Error> {
    let mut rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM integration_results WHERE sub_account_id = $1 AND account_id = $2 AND connection_id = $3 AND record_id = $4"),
            params![&place.sub_account_id, &place.account_id, connection, record],
        )
        .await?;
    let live = rows.iter().position(|row| row.bool("gone") != Some(true)).map(|at| rows.remove(at));
    Ok(Already { live, gone: rows.len() })
}

pub async fn list(db: &Db, hub: &Hub, place: &Place, record: &str) -> Result<Vec<Value>, Error> {
    let columns = COLUMNS.split(", ").map(|column| format!("r.{column}")).collect::<Vec<_>>().join(", ");
    let rows = db
        .query(
            &format!(
                "SELECT {columns} FROM integration_results r
                   JOIN integration_connections c ON c.sub_account_id = r.sub_account_id AND c.account_id = r.account_id AND c.id = r.connection_id
                  WHERE r.sub_account_id = $1 AND r.account_id = $2 AND c.provider = $3 AND r.record_id = $4 ORDER BY r.gone, r.posted_at DESC"
            ),
            params![&place.sub_account_id, &place.account_id, hub.about.id, record],
        )
        .await?;
    Ok(rows.iter().map(|row| out(hub, row)).collect())
}

fn snapshot(thing: &Thing, gone: bool) -> JsonObject {
    json_object(&json!({"number": thing.number, "link": thing.link, "status": thing.state, "deleted": gone}))
}

pub async fn hear(hub: &Hub, ctx: &Ctx, place: &Place, connection: &Row, told: &Followed) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let connection_id = connection.string("id");
    let thing = &told.thing;
    let Some(row) = one(
        db,
        &format!(
            "SELECT {COLUMNS} FROM integration_results
              WHERE sub_account_id = $1 AND account_id = $2 AND connection_id = $3 AND outside_id = $4 AND state_at < $5::timestamptz FOR UPDATE"
        ),
        params![&place.sub_account_id, &place.account_id, &connection_id, &thing.id, &thing.at],
    )
    .await?
    else {
        return Ok(false);
    };
    let id = row.string("id");
    let kept = |name: &str, said: &str| if said.is_empty() { row.string(name) } else { said.to_owned() };
    let now = Thing {
        number: kept("number", &thing.number),
        link: kept("link", &thing.link),
        state_id: kept("state_id", &thing.state_id),
        state: kept("state", &thing.state),
        state_kind: kept("state_kind", &thing.state_kind),
        ..thing.clone()
    };
    let restored = row.bool("gone") == Some(true) && !told.gone;
    let gone = told.gone || (restored && already(db, place, &connection_id, &row.string("record_id")).await?.live.is_some());
    db.execute(
        "UPDATE integration_results SET number = $4, link = $5, state_id = $6, state = $7, state_kind = $8, state_at = $9::timestamptz, gone = $10
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id, &place.account_id, &id, &now.number, &now.link, &now.state_id, &now.state, &now.state_kind, &now.at, gone],
    )
    .await?;
    let before = Thing {
        id: thing.id.clone(),
        number: row.string("number"),
        link: row.string("link"),
        state_id: row.string("state_id"),
        state: row.string("state"),
        state_kind: row.string("state_kind"),
        at: String::new(),
    };
    let (was, is) = (snapshot(&before, row.bool("gone") == Some(true)), snapshot(&now, gone));
    if was == is {
        return Ok(false);
    }
    ctx.activity.change(ChangeLine::new(format!("{}-result", hub.about.id), id, Some(was), Some(is), None, 1));
    let ours = told.by.is_some() && told.by == connection.str("own_id");
    if before.state_id != now.state_id && !gone && !ours {
        let facts = json_object(&json!({
            "connectionId": connection_id,
            hub.about.places.key: row.value("place"),
            "number": now.number,
            "link": now.link,
            "status": now.state,
            "statusKind": now.state_kind,
            "from": before.state,
        }));
        ctx.activity.event(BusinessEventInput {
            record_kind: row.str("record_kind"),
            record_id: row.str("record_id"),
            ..BusinessEventInput::new(told.event, facts)
        });
    }
    Ok(true)
}

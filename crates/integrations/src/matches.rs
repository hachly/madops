// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::JsonObject;
use madops_base::params;
use madops_base::record::hooks::MergedHook;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, db_of, invalid, kept, not_found, one, place_of};
use serde_json::{Value, json};

use crate::Setup;
use crate::connections::{COLUMNS, load, snapshot};
use crate::hub::Hub;

pub const COMPANY: &str = "company";
pub const COMPANY_GET: &str = "companies.get";

#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub name: String,
    pub company: String,
}

pub fn matched(row: &Row) -> BTreeMap<String, Match> {
    let (ids, records) = (row.value("place_ids"), row.value("place_records"));
    let name_of = |id: &Value| ids.as_object().into_iter().flatten().find(|(_, held)| *held == id).map(|(name, _)| name.clone());
    ids.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, id)| {
            let name = name_of(id)?;
            Some((id.as_str()?.to_owned(), Match { company: records[&name].as_str()?.to_owned(), name }))
        })
        .collect()
}

pub async fn company_name(ctx: &Ctx, id: &str) -> Result<Option<String>, Error> {
    match ctx.tools().call(COMPANY_GET, json!({"id": id})).await?.into_result() {
        Ok(company) => Ok(Some(company["name"].as_str().unwrap_or_default().to_owned())),
        Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub struct Change {
    pub id: String,
    pub name: String,
    pub company: Option<String>,
}

pub async fn change(hub: &Arc<Hub>, ctx: &Ctx, connection: &str, changes: Vec<Change>, named: &BTreeMap<String, String>) -> Result<Row, Error> {
    let place = place_of(&ctx.tenant)?;
    let db = db_of(ctx)?;
    let row = load(db, hub, &place, connection, true).await?.ok_or_else(not_found)?;
    if row.string("status") != "connected" {
        return Err(invalid("connectionId", format!("{} is not connected here; connect it again first.", hub.about.name)).into());
    }
    let before = matched(&row);
    let mut after = before.clone();
    for change in changes {
        match change.company {
            Some(company) => {
                let name = before.get(&change.id).map_or(change.name, |held| held.name.clone());
                after.insert(change.id, Match { name, company })
            }
            None => after.remove(&change.id),
        };
    }
    if after.values().map(|one| &one.name).collect::<BTreeSet<_>>().len() < after.len() {
        after.retain(|id, one| named.get(id).map(|name| one.name.clone_from(name)).is_some());
    }
    if after != before {
        let version = save(db, &place, connection, &after).await?;
        let saved = load(db, hub, &place, connection, false).await?.ok_or_else(not_found)?;
        log(hub, ctx, &row, &saved, version);
        return Ok(saved);
    }
    Ok(kept(ctx, row))
}

fn log(hub: &Hub, ctx: &Ctx, before: &Row, after: &Row, version: i64) {
    let line = |row: &Row| {
        let mut line = snapshot(hub, row);
        line.insert("companies".into(), row.value("place_records"));
        Some(line)
    };
    ctx.activity.change(ChangeLine::new(hub.kind(), before.string("id"), line(before), line(after), before.i64("version"), version));
}

async fn save(db: &Db, place: &Place, id: &str, matches: &BTreeMap<String, Match>) -> Result<i64, Error> {
    let mut names: Vec<&str> = matches.values().map(|one| one.name.as_str()).collect();
    names.sort_unstable();
    let ids: JsonObject = matches.iter().map(|(id, one)| (one.name.clone(), json!(id))).collect();
    let records: JsonObject = matches.values().map(|one| (one.name.clone(), json!(one.company))).collect();
    let rows = db
        .query(
            "UPDATE integration_connections SET places = $4, place_ids = $5, place_records = $6, version = version + 1
              WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, id, Param::json(&json!(names)), Param::json(&json!(ids)), Param::json(&json!(records))],
        )
        .await?;
    Ok(rows.first().and_then(|row| row.i64("version")).unwrap_or(0))
}

pub fn follow_company_merge(setup: &Setup) -> MergedHook {
    let setup = setup.clone();
    Arc::new(move |ctx, place, merge| {
        let hub = setup.hub();
        Box::pin(async move {
            if merge.kind != COMPANY {
                return Ok(());
            }
            let db = db_of(&ctx)?;
            let rows = db
                .query(
                    &format!(
                        "SELECT {COLUMNS} FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3
                            AND EXISTS (SELECT 1 FROM jsonb_each_text(place_records) r WHERE r.value = $4) ORDER BY id FOR UPDATE"
                    ),
                    params![&place.sub_account_id, &place.account_id, hub.about.id, &merge.merged_id],
                )
                .await?;
            for row in rows {
                let mut matches = matched(&row);
                for one in matches.values_mut().filter(|one| one.company == merge.merged_id) {
                    one.company.clone_from(&merge.kept_id);
                }
                let id = row.string("id");
                let version = save(db, &place, &id, &matches).await?;
                if let Some(saved) = load(db, &hub, &place, &id, false).await? {
                    log(&hub, &ctx, &row, &saved, version);
                }
            }
            Ok(())
        })
    })
}

pub struct MatchUndo;

#[async_trait]
impl RecordUndoTarget for MatchUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT version::text AS version FROM integration_connections WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE",
            params![&place.sub_account_id, &place.account_id, id],
        )
        .await?;
        Ok(row.and_then(|row| row.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let row = one(
            db,
            "UPDATE integration_connections SET place_records = $4, version = version + 1
              WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, id, Param::json(&state["companies"])],
        )
        .await?;
        Ok(Restored { version: row.and_then(|row| row.i64("version")).unwrap_or(0), ..Restored::default() })
    }
}

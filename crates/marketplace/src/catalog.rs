// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use madops_base::collate::locale_compare;
use madops_base::context::Ctx;
use madops_base::db::{Database, Param, Row};
use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::json::{js_number, num};
use madops_base::params;
use madops_base::shared::js::to_lower;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::shapes::Page;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Content {
    pub name: String,
    pub tagline: Option<String>,
    pub description: String,
    pub screenshots: Vec<String>,
    pub price: Value,
    pub support_contact: Value,
    pub scopes: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub n: i64,
    #[serde(flatten)]
    pub content: Content,
    pub submitted_at: String,
}

pub struct ListingRow {
    pub account_id: String,
    pub id: String,
    pub sub_account_id: Option<String>,
    pub live: Option<Version>,
    pub pending: Option<Version>,
    pub withdrawn: bool,
    pub private_link_hash: Option<String>,
    pub version: i64,
}

impl ListingRow {
    pub fn read(row: Row) -> Result<Self, Error> {
        Ok(Self {
            account_id: row.string("account_id"),
            id: row.string("id"),
            sub_account_id: row.str("sub_account_id"),
            live: serde_json::from_value(row.value("live"))?,
            pending: serde_json::from_value(row.value("pending"))?,
            withdrawn: row.bool("withdrawn").unwrap_or(false),
            private_link_hash: row.str("private_link_hash"),
            version: row.i64("version").unwrap_or(0),
        })
    }

    pub fn latest(&self) -> Option<&Version> {
        self.pending.as_ref().or(self.live.as_ref())
    }
}

pub struct Decision {
    pub n: i64,
    pub decision: String,
    pub note: Option<String>,
    pub at: i64,
}

pub struct State {
    pub row: ListingRow,
    pub decisions: Vec<Decision>,
    pub pending_state: Option<&'static str>,
    pub pending_approved: bool,
    pub review_note: Option<String>,
    pub taken_down: bool,
    pub listed: bool,
    pub status: &'static str,
}

impl State {
    pub fn new(row: ListingRow, decisions: Vec<Decision>) -> Self {
        let mut pending_decision = None;
        let mut approved_at = None;
        let mut take_down = None;
        for d in &decisions {
            if d.decision == "take-down" {
                take_down = Some(d);
            } else {
                if d.decision == "approve" {
                    approved_at = Some(d.at.max(approved_at.unwrap_or(0)));
                }
                if row.pending.as_ref().is_some_and(|v| v.n == d.n) {
                    pending_decision = Some(d);
                }
            }
        }
        let pending_approved = pending_decision.is_some_and(|d| d.decision == "approve");
        let has_live = pending_approved || row.live.is_some();
        let taken_down = take_down.is_some_and(|d| approved_at.is_none_or(|at| d.at >= at));
        let listed = has_live && !row.withdrawn && !taken_down;
        let pending_state = if pending_approved || row.pending.is_none() {
            None
        } else if pending_decision.is_some_and(|d| d.decision == "reject") {
            Some("rejected")
        } else {
            Some("in-review")
        };
        let status = if listed {
            "listed"
        } else if has_live {
            "unlisted"
        } else {
            pending_state.unwrap_or("in-review")
        };
        let review_note = if taken_down {
            take_down.and_then(|d| d.note.clone())
        } else if pending_state == Some("rejected") {
            pending_decision.and_then(|d| d.note.clone())
        } else {
            None
        };
        Self { row, decisions, pending_state, pending_approved, review_note, taken_down, listed, status }
    }

    pub fn live(&self) -> Option<&Version> {
        if self.pending_approved { self.row.pending.as_ref() } else { self.row.live.as_ref() }
    }

    pub fn pending(&self) -> Option<&Version> {
        if self.pending_approved { None } else { self.row.pending.as_ref() }
    }

    pub fn out(&self) -> Value {
        json!({
            "developerAppId": self.row.id, "status": self.status,
            "live": self.live(), "pending": self.pending(), "pendingState": self.pending_state,
            "reviewNote": self.review_note, "withdrawn": self.row.withdrawn, "takenDown": self.taken_down,
            "hasPrivateLink": self.row.private_link_hash.is_some(),
        })
    }
}

pub struct Catalog(pub Database);

fn id_array(ids: IndexSet<&str>) -> Param {
    Param::array(&ids.into_iter().collect::<Vec<_>>())
}

impl Catalog {
    pub fn of(ctx: &Ctx) -> Result<Arc<Self>, Error> {
        ctx.services.seams().get()
    }

    async fn query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
        let db = Database::borrow(&self.0.migrator).await?;
        Ok(db.query(sql, params).await?)
    }

    async fn decisions_by_listing(&self, ids: IndexSet<&str>) -> Result<HashMap<(String, String), Vec<Decision>>, Error> {
        let found = self
            .query(
                "SELECT listing_account_id, listing_id, n, decision, note, decided_at FROM marketplace_decisions
             WHERE account_id = tenancy.install_account_id() AND listing_id = ANY ($1::uuid[])
             ORDER BY decided_at, id",
                &[id_array(ids)],
            )
            .await?;
        let mut by_listing: HashMap<_, Vec<Decision>> = HashMap::new();
        for d in found {
            let key = (d.string("listing_account_id"), d.string("listing_id"));
            by_listing.entry(key).or_default().push(Decision {
                n: d.i64("n").unwrap_or(0),
                decision: d.string("decision"),
                note: d.str("note"),
                at: d.ms("decided_at").unwrap_or(0),
            });
        }
        Ok(by_listing)
    }

    pub async fn decisions(&self, account_id: &str, id: &str) -> Result<Vec<Decision>, Error> {
        let mut decisions = self.decisions_by_listing(IndexSet::from([id])).await?;
        Ok(decisions.remove(&(account_id.to_owned(), id.to_owned())).unwrap_or_default())
    }

    async fn states(&self, rows: Vec<ListingRow>) -> Result<Vec<State>, Error> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut by_listing = self.decisions_by_listing(rows.iter().map(|r| r.id.as_str()).collect()).await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let decisions = by_listing.remove(&(row.account_id.clone(), row.id.clone())).unwrap_or_default();
                State::new(row, decisions)
            })
            .collect())
    }

    pub async fn state(&self, row: ListingRow) -> Result<State, Error> {
        Ok(self.states(vec![row]).await?.remove(0))
    }

    async fn select(&self, condition: &str, params: &[Param], tail: &str) -> Result<Vec<State>, Error> {
        let sql = format!(
            "SELECT l.account_id, l.id, l.sub_account_id, l.live, l.pending, l.withdrawn, l.private_link_hash, l.version::text AS version
                           FROM marketplace_listings l WHERE l.deleted_at IS NULL AND ({condition}) {tail}"
        );
        let rows = self.query(&sql, params).await?.into_iter().map(ListingRow::read).collect::<Result<_, _>>()?;
        self.states(rows).await
    }

    pub async fn listing(&self, id: &str) -> Result<Option<State>, Error> {
        Ok(self.select("l.id = $1", params![id], "").await?.into_iter().next())
    }

    pub async fn waiting(&self) -> Result<Vec<(State, String)>, Error> {
        let found = self.select("l.pending IS NOT NULL", &[], "").await?;
        let accounts: IndexSet<_> = found.iter().map(|s| s.row.account_id.as_str()).collect();
        let mut names = HashMap::new();
        if !accounts.is_empty() {
            for r in self.query("SELECT id, name FROM accounts WHERE id = ANY ($1::uuid[])", &[id_array(accounts)]).await? {
                names.insert(r.string("id"), r.string("name"));
            }
        }
        let mut waiting: Vec<_> = found
            .into_iter()
            .filter(|s| s.pending_state == Some("in-review"))
            .map(|s| {
                let name = names.get(&s.row.account_id).cloned().unwrap_or_default();
                (s, name)
            })
            .collect();
        fn submitted(state: &State) -> &str {
            state.pending().map_or("", |v| &v.submitted_at)
        }
        waiting.sort_by(|a, b| locale_compare(submitted(&a.0), submitted(&b.0)));
        Ok(waiting)
    }
    pub async fn listings(&self, ids: &[String]) -> Result<Vec<State>, Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids: IndexSet<_> = ids.iter().map(String::as_str).collect();
        self.select("l.id = ANY ($1::uuid[])", &[id_array(ids)], "").await
    }

    pub async fn listed(&self, query: Option<&str>, page: &Page) -> Result<(Vec<State>, Option<String>), Error> {
        let like = query.map(|q| format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
        let lower = query.map(to_lower);
        let chunk = (page.limit + 1).max(50);
        let mut at = page.offset;
        let mut states = Vec::new();
        loop {
            let offset = if at.is_infinite() { "Infinity".to_owned() } else { js_number(at) };
            let found = self.select(
                "NOT l.withdrawn AND (l.live IS NOT NULL OR l.pending IS NOT NULL)
                 AND ($1::text IS NULL OR concat_ws(' ', l.live->>'name', l.live->>'tagline', l.live->>'description', l.pending->>'name', l.pending->>'tagline', l.pending->>'description') ILIKE $1)",
                params![like.as_deref(), offset, chunk],
                r#"ORDER BY lower(coalesce(l.live->>'name', l.pending->>'name')) COLLATE "C", l.id OFFSET $2 LIMIT $3"#,
            ).await?;
            let count = found.len();
            for state in found {
                let shows = state.listed
                    && state.live().is_some_and(|v| {
                        let c = &v.content;
                        lower
                            .as_ref()
                            .is_none_or(|q| [Some(&c.name), c.tagline.as_ref(), Some(&c.description)].into_iter().flatten().any(|t| to_lower(t).contains(q)))
                    });
                if shows {
                    if states.len() == page.limit {
                        return Ok((states, Some(js_number(at))));
                    }
                    states.push(state);
                }
                at += 1.0;
            }
            if count < chunk {
                return Ok((states, None));
            }
        }
    }

    pub async fn ratings(&self, ids: &[String]) -> Result<HashMap<String, Value>, Error> {
        let mut ratings = HashMap::new();
        if !ids.is_empty() {
            let ids: IndexSet<_> = ids.iter().map(String::as_str).collect();
            let rows = self
                .query(
                    "SELECT developer_app_id, avg(stars)::float8 AS average, count(*)::int AS count FROM marketplace_reviews
                 WHERE developer_app_id = ANY ($1::uuid[]) GROUP BY developer_app_id",
                    &[id_array(ids)],
                )
                .await?;
            for r in rows {
                let average = r.f64("average").map(|v| num((v * 10.0).round() / 10.0));
                ratings.insert(r.string("developer_app_id"), json!({ "average": average, "count": r.i64("count") }));
            }
        }
        Ok(ratings)
    }

    pub async fn reviews(&self, id: &str, limit: usize) -> Result<Vec<Row>, Error> {
        self.query(
            "SELECT account_id, user_id, stars, body, updated_at FROM marketplace_reviews WHERE developer_app_id = $1 ORDER BY updated_at DESC, id DESC LIMIT $2",
            params![id, limit],
        ).await
    }
}

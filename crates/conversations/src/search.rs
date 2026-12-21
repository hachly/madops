// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{JsonObject, js_number};
use madops_base::seams::search::{
    IndexName, Keyset, KeysetKind, OneSearch, SearchIndex, SearchPlace, SearchSource, SourceIndex,
    quoted,
};
use serde_json::json;

use crate::objects::MESSAGE;
use crate::util::{arr, id_of, ms, rows_of, s, text};

pub const SEARCHED_SQL: &str = "m.kind IN ('message', 'call', 'voicemail', 'feedback')";

pub struct Messages;

#[async_trait]
impl SearchSource for Messages {
    fn index(&self) -> SourceIndex {
        SourceIndex::Messages
    }

    fn takes(&self, kind: &str) -> bool {
        kind == MESSAGE.kind
    }

    async fn documents(
        &self,
        db: &Db,
        place: &SearchPlace,
        _kind: &str,
        ids: &[String],
        _hidden: &[String],
    ) -> Result<Vec<JsonObject>, Error> {
        let found = rows_of(
            db,
            &format!(
                "SELECT m.id, m.channel, m.at, m.subject, m.body FROM messages m
       JOIN conversations c ON c.sub_account_id = m.sub_account_id AND c.account_id = m.account_id AND c.id = m.conversation_id
       WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.id = ANY ($3::uuid[]) AND {SEARCHED_SQL} AND m.deleted_at IS NULL AND c.deleted_at IS NULL"
            ),
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), arr(ids)],
        )
        .await?;
        Ok(found
            .iter()
            .map(|m| {
                let text_parts: Vec<String> = [text(m, "subject").unwrap_or_default(), s(m, "body")].into_iter().filter(|t| !t.is_empty()).collect();
                let doc = json!({ "id": id_of(m), "sub": place.sub_account_id, "channel": s(m, "channel"), "at": ms(m, "at"), "text": text_parts });
                doc.as_object().cloned().unwrap_or_default()
            })
            .collect())
    }

    async fn every(
        &self,
        db: &Db,
        after: Option<&Keyset>,
        limit: i64,
        _sub: Option<&str>,
    ) -> Result<Vec<KeysetKind>, Error> {
        let found = rows_of(
            db,
            &format!(
                "SELECT sub_account_id AS sub, account_id AS acct, kind, id FROM messages m
       WHERE {SEARCHED_SQL} AND deleted_at IS NULL AND ($1::uuid IS NULL OR (sub_account_id, account_id, id) > ($1::uuid, $2::uuid, $3::uuid))
       ORDER BY sub_account_id, account_id, id LIMIT $4"
            ),
            &[
                Param::from(after.map(|a| a.sub.clone())),
                Param::from(after.map(|a| a.acct.clone())),
                Param::from(after.map(|a| a.id.clone())),
                Param::from(limit),
            ],
        )
        .await?;
        Ok(found
            .iter()
            .map(|r| KeysetKind {
                sub: s(r, "sub"),
                acct: s(r, "acct"),
                kind: s(r, "kind"),
                id: id_of(r),
            })
            .collect())
    }
}

const CANDIDATES: usize = 1_000;

pub async fn message_candidates(
    index: &dyn SearchIndex,
    sub_account_id: &str,
    q: &str,
    channel: Option<&str>,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<Vec<String>, Error> {
    let mut conditions = vec![format!("sub = {}", quoted(sub_account_id))];
    if let Some(channel) = channel {
        conditions.push(format!("channel = {}", quoted(channel)));
    }
    let parsed = |text: &str| {
        madops_base::js::date_parse(text).map_or_else(|| "NaN".to_owned(), |n| js_number(n as f64))
    };
    if let Some(from) = from {
        conditions.push(format!("at >= {}", parsed(from)));
    }
    if let Some(to) = to {
        conditions.push(format!("at <= {}", parsed(to)));
    }
    let asked = OneSearch {
        q: q.to_owned(),
        filter: conditions.join(" AND "),
        limit: CANDIDATES,
        attributes_to_retrieve: vec!["id".to_owned()],
        attributes_to_search_on: vec!["text".to_owned()],
        matching_strategy: "all".to_owned(),
    };
    match index.search(IndexName::Messages, asked).await {
        Ok(hits) => Ok(hits
            .iter()
            .map(|hit| hit.get("id").map(crate::util::str_of).unwrap_or_default())
            .collect()),
        Err(error) if error.is("index_not_found") || error.is("invalid_search_filter") => {
            Ok(Vec::new())
        }
        Err(error) => Err(error.into()),
    }
}

pub fn messages_source() -> std::sync::Arc<dyn SearchSource> {
    std::sync::Arc::new(Messages)
}

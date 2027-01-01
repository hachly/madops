// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::*;
use madops_base::{
    db::{Param, Row},
    params,
};

const REVIEW: &str = "ref, account_sid, kind, asked_as, resources, status, reason, detail, decisions, reported, extract(epoch FROM now() - created_at)::float8 AS age_seconds";
const SIGNED_IN: &str = "EXISTS (SELECT 1 FROM tenancy.provider_connections c WHERE c.provider = 'twilio' AND c.ref = account_sid AND c.revoked_at IS NULL)";
const REGISTRATION: &str = "number_sid, account_sid, service, leaving, event_at, extract(epoch FROM now() - asked_at)::float8 / 3600 AS asked_hours";

pub(super) struct Review {
    pub reference: String,
    pub account: String,
    pub kind: String,
    pub asked_as: String,
    pub resources: Value,
    pub status: String,
    pub reason: Option<String>,
    pub detail: Value,
    pub decisions: i64,
    pub reported: bool,
    pub age_seconds: f64,
    pub facts: Option<Value>,
}

impl Review {
    fn from_row(row: &Row) -> Self {
        Self {
            reference: row.string("ref"),
            account: row.string("account_sid"),
            kind: row.string("kind"),
            asked_as: row.string("asked_as"),
            resources: row.value("resources"),
            status: row.string("status"),
            reason: row.str("reason"),
            detail: match row.value("detail") {
                Value::Null => json!({}),
                v => v,
            },
            decisions: row.i64("decisions").unwrap_or_default(),
            reported: row.bool("reported").unwrap_or(false),
            age_seconds: row.f64("age_seconds").unwrap_or_default(),
            facts: None,
        }
    }

    pub fn resource(&self, key: &str) -> Option<&str> {
        self.resources[key].as_str()
    }
    pub fn has_ask(&self, kind: &str) -> bool {
        let prefix = format!("ask:{kind}:");
        self.resources
            .as_object()
            .is_some_and(|r| r.keys().any(|k| k.starts_with(&prefix)))
    }
}

pub(super) struct Move {
    pub number_sid: String,
    pub account: String,
    pub service: String,
    pub leaving: Option<String>,
    pub asked_hours: f64,
}

impl Move {
    fn from_row(row: &Row) -> Self {
        Self {
            number_sid: row.string("number_sid"),
            account: row.string("account_sid"),
            service: row.string("service"),
            leaving: row.str("leaving"),
            asked_hours: row.f64("asked_hours").unwrap_or_default(),
        }
    }
}

impl Twilio {
    async fn review_rows(&self, sql: &str, values: &[Param]) -> Result<Vec<Review>, Error> {
        Ok(self
            .query(sql, values)
            .await?
            .iter()
            .map(Review::from_row)
            .collect())
    }

    async fn review_row(&self, sql: &str, values: &[Param]) -> Result<Option<Review>, Error> {
        Ok(self.query(sql, values).await?.first().map(Review::from_row))
    }

    pub(super) async fn keep_review(
        &self,
        reference: &str,
        account: &str,
        kind: &str,
        asked_as: &str,
        resources: &Value,
    ) -> Result<Review, Error> {
        self.review_row(&format!("INSERT INTO twilio.reviews (ref, account_sid, kind, asked_as, resources) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (account_sid, kind, asked_as) DO UPDATE SET ref = EXCLUDED.ref, resources = twilio.reviews.resources || EXCLUDED.resources
         RETURNING {REVIEW}"),params![reference,account,kind,asked_as,Param::json(resources)]).await?.ok_or_else(||Error::other("the review was not kept"))
    }
    pub(super) async fn kept(&self, row: &Review, resources: Value) -> Result<Review, Error> {
        self.keep_review(
            &row.reference,
            &row.account,
            &row.kind,
            &row.asked_as,
            &resources,
        )
        .await
    }
    pub(super) async fn review(&self, reference: &str) -> Result<Option<Review>, Error> {
        self.review_row(
            &format!("SELECT {REVIEW} FROM twilio.reviews WHERE ref = $1"),
            params![reference],
        )
        .await
    }
    pub(crate) async fn bundle_address(&self, reference: &str) -> Result<Option<String>, Error> {
        Ok(self
            .review(reference)
            .await?
            .and_then(|r| r.resource("address").map(str::to_owned)))
    }
    pub(super) async fn review_asked(
        &self,
        account: &str,
        kind: &str,
        asked_as: &str,
    ) -> Result<Option<Review>, Error> {
        self.review_row(&format!("SELECT {REVIEW} FROM twilio.reviews WHERE account_sid = $1 AND kind = $2 AND asked_as = $3"),params![account,kind,asked_as]).await
    }
    pub(super) async fn review_addresses(&self, account: Option<&str>) -> Result<(), Error> {
        self.execute("INSERT INTO twilio.reviews (ref, account_sid, kind, asked_as, resources)
           SELECT ref, account_sid, $2, ref, jsonb_build_object('number', number_sid) FROM twilio.numbers
            WHERE number_sid IS NOT NULL AND held_at IS NULL AND ($1::text IS NULL OR account_sid = $1)
         ON CONFLICT (ref) DO UPDATE SET account_sid = EXCLUDED.account_sid, asked_as = EXCLUDED.asked_as, resources = EXCLUDED.resources,
             status = 'pending', reason = NULL, reported = false, decisions = reviews.decisions + 1
           WHERE reviews.kind = $2 AND (reviews.account_sid, reviews.resources ->> 'number') IS DISTINCT FROM (EXCLUDED.account_sid, EXCLUDED.resources ->> 'number')",params![account,EMERGENCY]).await?;
        Ok(())
    }
    pub(super) async fn pending_reviews(
        &self,
        account: Option<&str>,
    ) -> Result<Vec<Review>, Error> {
        self.review_rows(&format!("UPDATE twilio.reviews SET checked_at = now() WHERE ref IN (
           SELECT ref FROM twilio.reviews WHERE (status = 'pending' OR NOT reported) AND ($1::text IS NULL OR account_sid = $1) AND {SIGNED_IN}
           ORDER BY checked_at LIMIT $2 FOR UPDATE SKIP LOCKED)
         RETURNING {REVIEW}"),params![account,50]).await
    }
    pub(super) async fn decide_review(
        &self,
        reference: &str,
        status: &str,
        reason: Option<&str>,
        detail: &Value,
    ) -> Result<(), Error> {
        self.execute("UPDATE twilio.reviews SET status = $2, reason = $3, detail = $4 WHERE ref = $1 AND status = 'pending'",params![reference,status,reason,Param::json(detail)]).await?;
        Ok(())
    }
    pub(super) async fn redecide_review(
        &self,
        reference: &str,
        status: &str,
        reason: Option<&str>,
        detail: &Value,
    ) -> Result<(), Error> {
        self.execute("UPDATE twilio.reviews SET status = $2, reason = $3, detail = $4, decisions = decisions + 1, reported = false WHERE ref = $1 AND status NOT IN ('pending', 'withdrawn')",params![reference,status,reason,Param::json(detail)]).await?;
        Ok(())
    }
    pub(super) async fn watched_reviews(
        &self,
        account: Option<&str>,
    ) -> Result<Vec<Review>, Error> {
        self.review_rows(&format!("UPDATE twilio.reviews SET checked_at = now() WHERE ref IN (
           SELECT ref FROM twilio.reviews WHERE kind = 'a2p-campaign' AND status IN ('approved', 'suspended', 'rejected') AND reported
             AND ($1::text IS NULL OR account_sid = $1) AND ($1::text IS NOT NULL OR checked_at < now() - make_interval(hours => $2)) AND {SIGNED_IN}
           ORDER BY checked_at LIMIT $3 FOR UPDATE SKIP LOCKED)
         RETURNING {REVIEW}"),params![account,24,50]).await
    }
    pub(super) async fn campaigns_of(&self, account: &str) -> Result<Vec<Review>, Error> {
        self.review_rows(&format!("SELECT {REVIEW} FROM twilio.reviews WHERE account_sid = $1 AND kind = $2 ORDER BY created_at, ref"),params![account,CAMPAIGN]).await
    }
    pub(super) async fn withdraw_review(&self, reference: &str) -> Result<(), Error> {
        self.execute(
            "UPDATE twilio.reviews SET status = 'withdrawn', reported = true WHERE ref = $1",
            params![reference],
        )
        .await?;
        Ok(())
    }
    pub(super) async fn refile_review(
        &self,
        reference: &str,
        asked_as: &str,
        resources: &Value,
    ) -> Result<Review, Error> {
        self.review_row(&format!("UPDATE twilio.reviews SET asked_as = $2, resources = resources || $3, status = 'pending', reason = NULL, detail = '{{}}', reported = false, checked_at = now() WHERE ref = $1 RETURNING {REVIEW}"),params![reference,asked_as,Param::json(resources)]).await?.ok_or_else(||Error::other("the review was not kept"))
    }
    pub(super) async fn touch_port(&self, reference: &str) -> Result<Option<Review>, Error> {
        self.review_row(&format!("UPDATE twilio.reviews SET checked_at = now() WHERE ref = $1 AND kind = $2 AND status = 'pending' AND checked_at < now() - interval '1 minute' RETURNING {REVIEW}"),params![reference,PORT]).await
    }
    pub(super) async fn reopen_review(
        &self,
        reference: &str,
        resources: &Value,
    ) -> Result<Option<Review>, Error> {
        self.review_row(&format!("UPDATE twilio.reviews SET resources = resources || $2, status = 'pending', reason = NULL, reported = false, checked_at = now() WHERE ref = $1 RETURNING {REVIEW}"),params![reference,Param::json(resources)]).await
    }
    pub(super) async fn claim_ask(
        &self,
        reference: &str,
        key: &str,
        note: Value,
    ) -> Result<bool, Error> {
        Ok(self.execute("UPDATE twilio.reviews SET resources = resources || jsonb_build_object($2::text, ($3::jsonb || jsonb_build_object('at', now()))::text) WHERE ref = $1 AND NOT resources ? $2",params![reference,key,Param::json(&note)]).await?>0)
    }
    pub(super) async fn not_kept_for(&self, reference: &str) -> Result<f64, Error> {
        let rows=self.query("UPDATE twilio.reviews SET resources = CASE WHEN resources ? 'notKeptAt' THEN resources ELSE resources || jsonb_build_object('notKeptAt', extract(epoch FROM now())::text) END
          WHERE ref = $1 RETURNING (extract(epoch FROM now()) - (resources ->> 'notKeptAt')::numeric)::text AS seconds",params![reference]).await?;
        Ok(rows
            .first()
            .and_then(|r| r.f64("seconds"))
            .unwrap_or_default())
    }
    pub(super) async fn drop_ask(&self, reference: &str, key: &str) -> Result<(), Error> {
        self.execute(
            "UPDATE twilio.reviews SET resources = resources - $2::text WHERE ref = $1",
            params![reference, key],
        )
        .await?;
        Ok(())
    }
    pub(super) async fn decided_brands(&self, account: Option<&str>) -> Result<Vec<Review>, Error> {
        self.review_rows(&format!("UPDATE twilio.reviews SET checked_at = now() WHERE ref IN (
           SELECT ref FROM twilio.reviews WHERE ($1::text IS NULL OR account_sid = $1) AND kind = $2 AND status <> 'pending' AND reported AND {SIGNED_IN}
           ORDER BY checked_at LIMIT $3 FOR UPDATE SKIP LOCKED)
         RETURNING {REVIEW}"),params![account,BRAND,if account.is_none(){10}else{50}]).await
    }
    pub(super) async fn reported_review(&self, reference: &str) -> Result<(), Error> {
        self.execute(
            "UPDATE twilio.reviews SET reported = true WHERE ref = $1",
            params![reference],
        )
        .await?;
        Ok(())
    }
    pub(super) async fn drop_review(&self, reference: &str) -> Result<(), Error> {
        self.execute(
            "DELETE FROM twilio.reviews WHERE ref = $1",
            params![reference],
        )
        .await?;
        Ok(())
    }
    pub(super) async fn port_followed(&self, port: &str, besides: &str) -> Result<bool, Error> {
        Ok(!self.query("SELECT 1 FROM twilio.reviews WHERE kind = $1 AND ref <> $2 AND $3 IN (ref, resources->>'port')", params![PORT, besides, port]).await?.is_empty())
    }
    pub(super) async fn review_time(&self) -> Result<i64, Error> {
        self.query("SELECT now() AS now", &[])
            .await?
            .first()
            .and_then(|r| r.ms("now"))
            .ok_or_else(|| Error::other("the database answered no time"))
    }
    pub(super) async fn registration(&self, number: &str) -> Result<Option<Move>, Error> {
        Ok(self
            .query(
                &format!("SELECT {REGISTRATION} FROM twilio.registrations WHERE number_sid = $1"),
                params![number],
            )
            .await?
            .first()
            .map(Move::from_row))
    }
    pub(super) async fn joining(
        &self,
        number: &str,
        account: &str,
        service: &str,
        leaving: Option<Option<&str>>,
    ) -> Result<(), Error> {
        self.execute("INSERT INTO twilio.registrations (number_sid, account_sid, service, leaving) VALUES ($1, $2, $3, $4)
         ON CONFLICT (number_sid) DO UPDATE SET account_sid = EXCLUDED.account_sid, service = EXCLUDED.service, asked_at = now(),
           leaving = CASE WHEN $5 THEN EXCLUDED.leaving ELSE twilio.registrations.leaving END",params![number,account,service,leaving.flatten(),leaving.is_some()]).await?;
        Ok(())
    }
    pub(super) async fn moved(&self, number: &str) -> Result<(), Error> {
        self.execute(
            "UPDATE twilio.registrations SET leaving = NULL WHERE number_sid = $1",
            params![number],
        )
        .await?;
        Ok(())
    }
    pub(super) async fn registration_event(
        &self,
        number: &str,
        service: &str,
        at: f64,
    ) -> Result<bool, Error> {
        Ok(self.execute("UPDATE twilio.registrations SET event_at = $3 WHERE number_sid = $1 AND service = $2 AND (event_at IS NULL OR event_at <= $3)",params![number,service,at]).await?>0)
    }
    pub(super) async fn moves(&self) -> Result<Vec<Move>, Error> {
        Ok(self.query(&format!("SELECT {REGISTRATION} FROM twilio.registrations WHERE leaving IS NOT NULL AND asked_at < now() - make_interval(mins => $1) AND {SIGNED_IN} ORDER BY asked_at LIMIT $2"),params![10,50]).await?.iter().map(Move::from_row).collect())
    }
}

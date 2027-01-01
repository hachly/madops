// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::Method;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::Row;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply, hosts::FrontFirst};
use madops_base::json::iso_ms;
use madops_base::kit::secrets;
use madops_base::params;
use madops_base::record::{Place, db_of, json_object, kept, one, place_of};
use madops_base::shared::js::len16;
use madops_base::tool::{IngressRequest, SignedIngress, VerifiedEvent};
use serde_json::{Value, json};

use crate::Setup;
use crate::connections::{COLUMNS, allowed, named};
use crate::follow;
use crate::hub::Hub;
use crate::matches::COMPANY;
use crate::provider::{Events, Followed, News, Told};

const KEPT_WITHIN_MS: i64 = 120_000;

pub fn path(id: &str) -> String {
    format!("/{id}/events/receive")
}

pub struct Challenge {
    pub hub: Arc<Hub>,
    pub events: &'static Events,
}

#[async_trait]
impl FrontFirst for Challenge {
    async fn answer(&self, request: &Incoming, _host: &str) -> Option<Answer> {
        if request.method != Method::POST || request.url.path() != path(self.hub.about.id) {
            return None;
        }
        let bytes = request.body.as_deref()?;
        let body = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned();
        let pressed = body.starts_with("payload=").then(|| madops_base::url::form_urlencoded::parse(body.as_bytes()).next().map(|(_, event)| event.into_owned())).flatten();
        if pressed.is_none() && len16(&body) > 10_000 {
            return None;
        }
        let answer = self.hub.provider.challenge(&serde_json::from_str(pressed.as_deref().unwrap_or(&body)).ok()?)?;
        let signed = &self.events.signed;
        let headers: BTreeMap<String, String> =
            [Some(signed.header), signed.timestamp].into_iter().flatten().filter_map(|name| Some((name.to_owned(), request.header(name)?.to_owned()))).collect();
        let secret = self.hub.signing_secret().await.ok()??;
        if !self.hub.provider.genuine(self.events, &IngressRequest { body: Some(body), headers, now: Some(self.hub.now()) }, &secret) {
            return None;
        }
        let mut reply = Reply::default();
        reply.header("cache-control", "no-store");
        Some(reply.body(200, Some("text/plain; charset=utf-8"), answer.into_bytes()))
    }
}

async fn being_kept(hub: &Hub, told: &Told) -> Result<bool, Error> {
    let News::Followed(Followed { made: Some((by, at)), .. }) = &told.news else { return Ok(false) };
    if hub.now() - at > KEPT_WITHIN_MS {
        return Ok(false);
    }
    let values = params![hub.about.id, &told.workspace, by];
    hub.platform
        .database
        .system(|db| async move {
            let sql = "SELECT 1 AS one FROM public.integration_connections WHERE provider = $1 AND workspace = $2 AND own_id = $3 AND status = 'connected' LIMIT 1";
            Ok(!db.query(sql, values).await?.is_empty())
        })
        .await
}

async fn verified(hub: &Hub, events: &Events, input: &Value, mut request: IngressRequest) -> Result<Option<Vec<VerifiedEvent>>, Error> {
    let Some(secret) = hub.signing_secret().await? else { return Ok(None) };
    request.now = Some(hub.now());
    if !hub.provider.genuine(events, &request, &secret) {
        return Ok(None);
    }
    let Some(told) = hub.provider.hear(input).filter(|told| !told.workspace.is_empty() && !told.event_id.is_empty()) else { return Ok(None) };
    let takers = takers(hub, &told).await?;
    Ok(if takers.is_empty() && being_kept(hub, &told).await? { None } else { Some(takers) })
}

async fn takers(hub: &Hub, told: &Told) -> Result<Vec<VerifiedEvent>, Error> {
    let followed = match &told.news {
        News::Followed(followed) => Some(followed.thing.id.clone()),
        _ => None,
    };
    let event_id = told.event_id.clone();
    let values = params![hub.about.id, &told.workspace, followed];
    hub.platform
        .database
        .system(|db| async move {
            let rows = db
                .query(
                    "SELECT DISTINCT c.id, c.account_id, c.sub_account_id
                       FROM tenancy.provider_connections c
                       JOIN public.integration_connections s ON s.sub_account_id = c.sub_account_id AND s.account_id = c.account_id AND s.provider = c.provider
                      WHERE c.provider = $1 AND c.revoked_at IS NULL AND c.ref IN (s.workspace, s.workspace || ' ' || s.sub_account_id)
                        AND s.workspace = $2 AND s.status = 'connected'
                        AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM public.integration_results r
                              WHERE r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.connection_id = s.id AND r.outside_id = $3))
                      ORDER BY c.id",
                    values,
                )
                .await?;
            Ok(rows
                .iter()
                .map(|row| VerifiedEvent {
                    connection_id: row.string("id"),
                    account_id: row.string("account_id"),
                    sub_account_id: row.str("sub_account_id"),
                    event_id: event_id.clone(),
                })
                .collect())
        })
        .await
}

pub fn ingress(setup: &Setup, events: &'static Events) -> SignedIngress {
    let every = setup.clone();
    let first = setup.clone();
    SignedIngress {
        verify: Arc::new(move |input, request| {
            let hub = first.hub();
            Box::pin(async move { Ok(verified(&hub, events, &input, request).await?.and_then(|all| all.into_iter().next())) })
        }),
        verify_all: Some(Arc::new(move |input, request| {
            let hub = every.hub();
            Box::pin(async move { verified(&hub, events, &input, request).await })
        })),
        replayed: Some(Arc::new(|mut saved| {
            saved["applied"] = false.into();
            saved
        })),
        quota: None,
        after_region_loss: None,
        address: None,
    }
}

fn allowed_place(row: &Row, told: &str) -> Option<String> {
    named(&allowed(row), told).map(|place| place.name.clone())
}

pub async fn receive(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let told = hub.provider.hear(&input).ok_or_else(|| Error::other(format!("{} sent an event that names no workspace", hub.about.name)))?;
    let row = one(
        db_of(&ctx)?,
        &format!(
            "SELECT {COLUMNS} FROM integration_connections
         WHERE sub_account_id = $1 AND account_id = $2 AND provider = $3 AND workspace = $4 AND status = 'connected' ORDER BY connected_at DESC LIMIT 1"
        ),
        params![&place.sub_account_id, &place.account_id, hub.about.id, &told.workspace],
    )
    .await?;
    let id = row.as_ref().map(|row| row.string("id"));
    let applied = match (&row, told.news) {
        (Some(row), News::InPlace { place: at, event, mut facts }) => match allowed_place(row, &at) {
            Some(name) => {
                facts.extend(json_object(&json!({"connectionId": id, "workspace": told.workspace, hub.about.places.key: name})));
                let mut event = BusinessEventInput::new(event, facts);
                event.record_id = row.value("place_records")[&name].as_str().map(str::to_owned);
                event.record_kind = event.record_id.as_ref().map(|_| COMPANY.to_owned());
                ctx.activity.event(event);
                true
            }
            None => false,
        },
        (Some(row), News::Followed(followed)) => follow::hear(&hub, &ctx, &place, row, &followed).await?,
        (Some(row), News::AccessEnded { at }) => access_ended(&hub, &ctx, &place, row, at).await?,
        _ => false,
    };
    let output = json!({"eventId": told.event_id, "applied": applied, "connectionId": id});
    Ok(if applied { output } else { kept(&ctx, output) })
}

async fn access_ended(hub: &Hub, ctx: &Ctx, place: &Place, row: &Row, at: i64) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let id = row.string("id");
    let ended = one(
        db,
        "UPDATE integration_connections SET status = 'revoked', token_secret_id = NULL, version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected' AND connected_at <= $4::timestamptz RETURNING version::text AS version",
        params![&place.sub_account_id, &place.account_id, &id, iso_ms(at)],
    )
    .await?;
    let Some(version) = ended.and_then(|row| row.i64("version")) else { return Ok(false) };
    if let Some(secret) = row.str("token_secret_id") {
        secrets::delete(db, &secret).await?;
    }
    let status = |status: &str| Some(json_object(&json!({"workspace": row.value("workspace"), "status": status})));
    ctx.activity.change(ChangeLine::new(hub.kind(), id, status("connected"), status("revoked"), row.i64("version"), version));
    Ok(true)
}

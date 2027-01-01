// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::front::log::report_error;
use madops_base::kit::secrets;
use madops_base::params;
use madops_base::record::{Place, one};
use madops_base::secrets::PutSecret;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};

use crate::hub::Hub;
use crate::provider::{TokenOf, Tokens};

const EARLY_MS: i64 = 60_000;
const LOOKS: u32 = 60;
const LOOK_EVERY: Duration = Duration::from_millis(500);
const SAVES: u32 = 5;

#[derive(Clone, Debug)]
pub struct Holder {
    pub place: Place,
    pub id: String,
    pub turn: i64,
}

#[derive(Clone, Debug)]
pub struct Held {
    pub secret: String,
    pub tokens: Tokens,
    turn: i64,
}

pub enum Access {
    Open(Held),
    Ended { secret: String },
    Closed,
}

pub fn tenant(place: &Place) -> TenantContext {
    TenantContext::new(&place.account_id, Some(place.sub_account_id.clone()), Principal::new(PrincipalKind::System, "integrations"), 1)
}

pub async fn lock_workspace(db: &Db, hub: &Hub, workspace: &str) -> Result<(), Error> {
    let key = format!("integrations:{}:{workspace}", hub.about.id);
    db.execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", params![key]).await?;
    Ok(())
}

pub async fn holders(hub: &Hub, workspace: &str) -> Result<Vec<Holder>, Error> {
    let values = params![hub.about.id, workspace];
    hub.platform
        .database
        .system(|db| async move {
            let rows = db
                .query(
                    "SELECT account_id, sub_account_id, id, token_turn::text AS turn FROM public.integration_connections
                      WHERE provider = $1 AND workspace = $2 AND status = 'connected' ORDER BY token_turn DESC, connected_at, id",
                    values,
                )
                .await?;
            Ok(rows
                .iter()
                .map(|row| Holder {
                    place: Place { account_id: row.string("account_id"), sub_account_id: row.string("sub_account_id") },
                    id: row.string("id"),
                    turn: row.i64("turn").unwrap_or(0),
                })
                .collect())
        })
        .await
}

pub async fn sharers(hub: &Hub, workspace: &str, id: &str) -> Result<Vec<Holder>, Error> {
    if hub.about.token_of != TokenOf::Workspace {
        return Ok(Vec::new());
    }
    Ok(holders(hub, workspace).await?.into_iter().filter(|holder| holder.id != id).collect())
}

pub async fn lock_person(db: &Db, hub: &Hub, person: &str) -> Result<(), Error> {
    lock_workspace(db, hub, &format!("person {person}")).await
}

pub async fn person_needed(db: &Db, hub: &Hub, tokens: &Tokens, id: &str) -> Result<bool, Error> {
    if hub.about.token_of != TokenOf::Person {
        return Ok(false);
    }
    let Some(person) = &tokens.person else { return Ok(true) };
    lock_person(db, hub, person).await?;
    let values = params![hub.about.id, person, id];
    hub.platform
        .database
        .system(|db| async move {
            let sql = "SELECT 1 FROM public.integration_connections WHERE provider = $1 AND approved_by = $2 AND id::text <> $3 AND status = 'connected' LIMIT 1";
            Ok(one(&db, sql, values).await?.is_some())
        })
        .await
}

pub async fn give_back(hub: &Hub, tokens: &Tokens) -> Result<(), Error> {
    if hub.about.token_of != TokenOf::Person {
        return hub.provider.revoke(hub, tokens).await;
    }
    hub.platform
        .database
        .system(|db| async move { if person_needed(&db, hub, tokens, "").await? { Ok(()) } else { hub.provider.revoke(hub, tokens).await } })
        .await
}

async fn held(hub: &Hub, place: &Place, id: &str) -> Result<Option<Held>, Error> {
    let purpose = hub.token_purpose();
    let values = params![&place.sub_account_id, &place.account_id, id];
    hub.platform
        .database
        .with_side_tenant(&tenant(place), |db| async move {
            let row = one(
                &db,
                "SELECT token_secret_id, token_turn::text AS turn FROM integration_connections
                  WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected'",
                values,
            )
            .await?;
            let Some((secret, turn)) = row.and_then(|row| Some((row.str("token_secret_id")?, row.i64("turn").unwrap_or(0)))) else { return Ok(None) };
            let sealed = secrets::get(&db, &secret, &purpose).await?;
            Ok(sealed.map(|sealed| Held { secret, tokens: Tokens::opened(sealed), turn }))
        })
        .await
}

pub async fn seal(db: &Db, hub: &Hub, tokens: &Tokens) -> Result<String, Error> {
    secrets::put(db, PutSecret { purpose: hub.token_purpose(), value: tokens.sealed()?, sub_account_id: None }).await
}

async fn keep(hub: &Hub, place: &Place, id: &str, turn: i64, tokens: &Tokens) -> Result<Option<Held>, Error> {
    let tokens = tokens.clone();
    let values = params![&place.sub_account_id, &place.account_id, id, turn.to_string()];
    hub.platform
        .database
        .with_side_tenant(&tenant(place), |db| async move {
            let row = one(
                &db,
                "SELECT token_secret_id FROM integration_connections
                  WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected' AND token_turn < $4::bigint FOR UPDATE",
                values,
            )
            .await?;
            let Some(old) = row.map(|row| row.string("token_secret_id")) else { return Ok(None) };
            let secret = seal(&db, hub, &tokens).await?;
            db.execute(
                "UPDATE integration_connections SET token_secret_id = $4, token_turn = $5::bigint, refresh_until = NULL
                  WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![&place.sub_account_id, &place.account_id, id, &secret, turn.to_string()],
            )
            .await?;
            secrets::delete(&db, &old).await?;
            Ok(Some(Held { secret, tokens, turn }))
        })
        .await
}

async fn keep_surely(hub: &Hub, place: &Place, id: &str, turn: i64, tokens: &Tokens) -> Result<Option<Held>, Error> {
    let mut tries = 1;
    loop {
        match keep(hub, place, id, turn, tokens).await {
            Err(_) if tries < SAVES => {
                tokio::time::sleep(LOOK_EVERY * tries).await;
                tries += 1;
            }
            kept => return kept,
        }
    }
}

pub async fn share(hub: &Hub, sharers: &[Holder], turn: i64, tokens: &Tokens) -> bool {
    let mut all = true;
    if tokens.refresh.is_none() {
        return all;
    }
    for holder in sharers.iter().filter(|holder| holder.turn < turn) {
        if let Err(error) = keep_surely(hub, &holder.place, &holder.id, turn, tokens).await {
            report_error("sharing a refreshed token", &error.to_string());
            all = false;
        }
    }
    all
}

async fn claim_refresh(hub: &Hub, workspace: &str, id: &str, turn: i64) -> Result<bool, Error> {
    let same_tokens = match hub.about.token_of {
        TokenOf::Workspace => "o.provider = c.provider AND o.workspace = c.workspace AND o.status = 'connected'",
        TokenOf::Approval | TokenOf::Person => "o.id = c.id",
    };
    let sql = format!(
        "UPDATE public.integration_connections c SET refresh_until = clock_timestamp() + interval '60 seconds'
          WHERE c.id = $1 AND c.status = 'connected' AND c.token_turn = $2::bigint
            AND NOT EXISTS (SELECT 1 FROM public.integration_connections o WHERE {same_tokens} AND (o.refresh_until > clock_timestamp() OR o.token_turn > c.token_turn))"
    );
    hub.platform
        .database
        .system(|db| async move {
            lock_workspace(&db, hub, workspace).await?;
            Ok(db.execute(&sql, params![id, turn.to_string()]).await? > 0)
        })
        .await
}

async fn release_refresh(hub: &Hub, id: &str) {
    let values: Vec<Param> = params![id].to_vec();
    let released = hub
        .platform
        .database
        .system(|db| async move { Ok(db.execute("UPDATE public.integration_connections SET refresh_until = NULL WHERE id = $1", &values).await?) })
        .await;
    if let Err(error) = released {
        report_error("ending a token refresh", &error.to_string());
    }
}

async fn refresh(hub: Arc<Hub>, place: Place, workspace: String, id: String, held: Held, refresh_token: String) -> Result<Option<Held>, Error> {
    let fresh = match hub.provider.refresh(&hub, &refresh_token).await {
        Ok(Some(fresh)) => Tokens { person: held.tokens.person.clone(), ..fresh },
        answer => {
            release_refresh(&hub, &id).await;
            return answer.map(|_| None);
        }
    };
    let turn = held.turn + 1;
    let kept = keep_surely(&hub, &place, &id, turn, &fresh).await;
    match sharers(&hub, &workspace, &id).await {
        Ok(sharers) if sharers.is_empty() && matches!(kept, Ok(None)) => give_back(&hub, &fresh).await?,
        Ok(sharers) => {
            share(&hub, &sharers, turn, &fresh).await;
        }
        Err(error) => report_error("sharing a refreshed token", &error.to_string()),
    }
    kept
}

pub async fn open(hub: &Arc<Hub>, place: &Place, workspace: &str, id: &str, refused: Option<&str>) -> Result<Access, Error> {
    for _ in 0..LOOKS {
        let found = match held(hub, place, id).await? {
            None => held(hub, place, id).await?,
            found => found,
        };
        let Some(held) = found else { return Ok(Access::Closed) };
        let still_good = refused != Some(held.tokens.access.as_str());
        let ending = held.tokens.expires_at.is_some_and(|at| at - EARLY_MS <= hub.now());
        let Some(refresh_token) = held.tokens.refresh.clone().filter(|_| ending || !still_good) else {
            return Ok(if still_good { Access::Open(held) } else { Access::Ended { secret: held.secret } });
        };
        if let Some(newest) = sharers(hub, workspace, id).await?.into_iter().find(|holder| holder.turn > held.turn) {
            if let Some(newer) = self::held(hub, &newest.place, &newest.id).await? {
                keep(hub, place, id, newer.turn, &newer.tokens).await?;
            }
            continue;
        }
        if !claim_refresh(hub, workspace, id, held.turn).await? {
            tokio::time::sleep(LOOK_EVERY).await;
            continue;
        }
        let secret = held.secret.clone();
        let refreshing = tokio::spawn(refresh(hub.clone(), place.clone(), workspace.to_owned(), id.to_owned(), held, refresh_token));
        match refreshing.await.map_err(|error| Error::other(error.to_string()))?? {
            Some(fresh) => return Ok(Access::Open(fresh)),
            None => match self::held(hub, place, id).await? {
                Some(now) if now.secret != secret => {}
                Some(_) => return Ok(Access::Ended { secret }),
                None => return Ok(Access::Closed),
            },
        }
    }
    Err(ToolError::new(ErrorCode::Internal, format!("{} is taking long to renew our access; try again shortly.", hub.about.name)).into())
}

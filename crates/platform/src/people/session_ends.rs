// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::Platform;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::identity::PasswordService;
use madops_base::identity::provider::PersonName;

use crate::util::migrator;

const BATCH: i64 = 50;

pub fn report(error: &Error) {
    #[cfg(feature = "harness")]
    madops_base::front::harness::unexpected(&error.to_string(), "platform.notifications (worker)");
    #[cfg(not(feature = "harness"))]
    madops_base::front::log::report_error("platform.worker", &error.to_string());
}

fn of(row: &Row) -> [Param; 2] {
    [Param::from(row.string("account_id")), Param::from(row.string("user_id"))]
}

async fn standing(m: &Db, row: &Row) -> Result<(bool, bool), Error> {
    let found = m
        .query(
            "SELECT u.deactivated_at IS NOT NULL AS removed, EXISTS (SELECT 1 FROM public.users o WHERE o.account_id = u.account_id AND o.email = u.email AND o.id <> u.id AND o.deactivated_at IS NULL) AS back
               FROM public.users u WHERE u.account_id = $1 AND u.id = $2",
            &of(row),
        )
        .await?;
    let is = |name: &str| found.first().and_then(|r| r.bool(name)) == Some(true);
    Ok((is("removed"), is("back")))
}

async fn end_one(m: &Db, passwords: &Arc<dyn PasswordService>, row: &Row) -> Result<(), Error> {
    let (_, back) = standing(m, row).await?;
    if let Some(host) = row.str("host").filter(|_| !back) {
        let email = row.string("email");
        if let Some(done) = passwords.end_sessions(&host, &email).await {
            done?;
        }
        if standing(m, row).await? == (true, false) {
            if let Some(done) = passwords.set_active(&host, &email, false).await {
                done?;
            }
        }
    }
    m.query("SELECT recovery.session_ended($1, $2)", &of(row)).await?;
    Ok(())
}

async fn name_one(m: &Db, passwords: &Arc<dyn PasswordService>, row: &Row, host: &str) -> Result<bool, Error> {
    let name = PersonName { first_name: row.string("first_name"), last_name: row.string("last_name"), display_name: row.string("name") };
    match passwords.set_name(host, &row.string("email"), &name).await {
        None => return Ok(false),
        Some(done) => done?,
    }
    let [account, user] = of(row);
    m.query("SELECT public.platform_sign_in_name_synced($1, $2, $3)", &[account, user, Param::from(row.string("asks"))]).await?;
    Ok(true)
}

async fn sync_names(m: &Db, passwords: &Arc<dyn PasswordService>) -> Result<(), Error> {
    let rows = m
        .query("SELECT account_id, user_id, asks, email, first_name, last_name, name, host FROM public.platform_sign_in_names_waiting($1)", &[Param::from(BATCH)])
        .await?;
    for row in &rows {
        let failed = |message: String| {
            let [account, user] = of(row);
            [account, user, Param::from(row.string("asks")), Param::from(message)]
        };
        let Some(host) = row.str("host") else {
            m.query("SELECT public.platform_sign_in_name_failed($1, $2, $3, $4)", &failed("the Account has no live app host yet".to_owned())).await?;
            continue;
        };
        match name_one(m, passwords, row, &host).await {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(error) => {
                m.query("SELECT public.platform_sign_in_name_failed($1, $2, $3, $4)", &failed(error.to_string())).await?;
                report(&error);
            }
        }
    }
    Ok(())
}

async fn pass(platform: &Platform) -> Result<(), Error> {
    let Some(passwords) = platform.seams.find::<dyn PasswordService>() else { return Ok(()) };
    let m = migrator(platform).await?;
    let rows = m.query("SELECT account_id, user_id, email, host FROM recovery.session_ends_waiting($1)", &[Param::from(BATCH)]).await?;
    for row in &rows {
        if let Err(error) = end_one(&m, &passwords, row).await {
            let [account, user] = of(row);
            m.query("SELECT recovery.session_end_failed($1, $2, $3)", &[account, user, Param::from(error.to_string())]).await?;
            report(&error);
        }
    }
    sync_names(&m, &passwords).await?;
    crate::auth::reset_entries::sweep(platform).await
}

static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn settle(platform: &Platform) {
    let _running = RUNNING.lock().await;
    if let Err(error) = pass(platform).await {
        report(&error);
    }
}

#[cfg(feature = "harness")]
static HELD: std::sync::Mutex<f64> = std::sync::Mutex::new(0.0);

#[cfg(feature = "harness")]
pub async fn advance(platform: &Platform, input: &serde_json::Value) -> Result<(), Error> {
    let ms = input.get("ms").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
    let holding = input.get("holding").and_then(serde_json::Value::as_array).is_some_and(|names| names.iter().any(|name| name.as_str() == Some("platform")));
    let waited = {
        let mut held = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if holding {
            *held += ms;
            return Ok(());
        }
        std::mem::take(&mut *held)
    };
    migrator(platform)
        .await?
        .query(
            "UPDATE platform_objects
              SET data = jsonb_set(data, '{expiresAt}', to_jsonb(to_char(((data->>'expiresAt')::timestamptz - make_interval(secs => $1::double precision / 1000)) AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')))
            WHERE kind = 'invitation' AND data->>'status' = 'waiting' AND data ? 'expiresAt'",
            &[Param::from(madops_base::shared::js::number_string(ms + waited))],
        )
        .await?;
    settle(platform).await;
    Ok(())
}

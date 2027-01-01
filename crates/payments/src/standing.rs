// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::front::Answer;
use madops_base::front::log::report_error;
use madops_base::params;
use madops_base::seams::payment_providers::{ACCESS_REVOKED, PaymentProvider, ProviderError, ProviderEvent, ProviderRefusal};
use serde_json::{Map, Value};

use crate::common::{provider_error, sql_one, sql_rows};
use crate::deps::deps_in;
use crate::stripe::hand_on;
use crate::util::{arr, n, s, st};

pub const WORKER: &str = "payments.standing";
pub const FIRST_MS: u64 = 10 * 60_000;
pub const EVERY_MS: u64 = 24 * 3_600_000;
pub const AS_OF: &str = "asOf";
const SOON_MS: i64 = 60_000;
pub const ANSWERS_IN: Duration = Duration::from_secs(5);

pub struct Standing {
    pub ready: bool,
    pub requirements: Vec<String>,
    pub losses: Option<String>,
    pub why: String,
}

fn words(value: &Value, key: &str) -> Vec<String> {
    arr(value, key).iter().filter_map(|r| r.as_str().map(str::to_owned)).collect()
}

impl Standing {
    pub fn of(data: &Map<String, Value>) -> Self {
        let data = Value::Object(data.clone());
        Self {
            ready: data["ready"] == true,
            requirements: words(&data, "requirements"),
            losses: s(&data, "lossesCarriedBy").filter(|l| ["provider", "platform"].contains(&l.as_str())),
            why: s(&data, "disabledReason").unwrap_or_default(),
        }
    }

    pub fn stopped(&self) -> bool {
        !self.ready && self.requirements.is_empty() && !self.why.is_empty() && !self.why.starts_with("requirements.") && !self.why.starts_with("action_required.")
    }

    pub fn is_kept_in(&self, account: &Value) -> bool {
        let sorted = |mut all: Vec<String>| {
            all.sort();
            all
        };
        st(account, "status") == if self.ready { "ready" } else { "onboarding" }
            && sorted(words(account, "requirements")) == sorted(self.requirements.clone())
            && (self.losses.is_none() || self.losses == s(account, "losses_carried_by"))
    }
}

#[derive(Clone)]
pub struct Reading {
    account: Value,
    type_: &'static str,
    data: Map<String, Value>,
}

pub type Turn = Arc<tokio::sync::Mutex<Option<(Instant, Result<Option<Reading>, String>)>>>;

async fn read(platform: &Platform, provider: &dyn PaymentProvider, provider_account_id: &str) -> Result<Option<Reading>, Error> {
    let (id, theirs) = (provider.id().to_owned(), provider_account_id.to_owned());
    let sql = "SELECT * FROM payments.accounts WHERE provider = $1 AND provider_account_id = $2 AND status <> 'disconnected' AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1";
    let kept = platform.database.system(|db| async move { sql_one(&db, sql, params![id, theirs]).await }).await?;
    let Some(account) = kept else { return Ok(None) };
    match standing(provider, provider_account_id).await? {
        Some(Ok(mut data)) => {
            data.insert(AS_OF.to_owned(), account["version"].clone());
            Ok(Some(Reading { account, type_: "account.updated", data }))
        }
        Some(Err(refusal)) if refusal.code == ACCESS_REVOKED && opens_another(platform, provider, provider_account_id).await? => {
            let data = Map::from_iter([(AS_OF.to_owned(), account["version"].clone())]);
            Ok(Some(Reading { account, type_: "account.disconnected", data }))
        }
        _ => Ok(None),
    }
}

async fn standing(provider: &dyn PaymentProvider, provider_account_id: &str) -> Result<Option<Result<Map<String, Value>, ProviderRefusal>>, Error> {
    match tokio::time::timeout(ANSWERS_IN, provider.standing(provider_account_id)).await {
        Err(_) => Err(Error::other("The payment provider did not answer in time")),
        Ok(Some(Err(ProviderError::Refusal(refusal)))) if !refusal.passes() => Ok(Some(Err(refusal))),
        Ok(Some(Err(error))) => Err(provider_error(error)),
        Ok(Some(Ok(now))) => Ok(Some(Ok(now))),
        Ok(None) => Ok(None),
    }
}

async fn opens_another(platform: &Platform, provider: &dyn PaymentProvider, provider_account_id: &str) -> Result<bool, Error> {
    let (id, theirs) = (provider.id().to_owned(), provider_account_id.to_owned());
    let sql = "SELECT provider_account_id FROM payments.accounts WHERE provider = $1 AND provider_account_id <> $2 AND status = 'ready' AND deleted_at IS NULL ORDER BY random() LIMIT 1";
    let Some(other) = platform.database.system(|db| async move { sql_one(&db, sql, params![id, theirs]).await }).await? else { return Ok(false) };
    Ok(matches!(standing(provider, &st(&other, "provider_account_id")).await?, Some(Ok(_))))
}

pub async fn read_and_hand_on(platform: &Platform, provider: &dyn PaymentProvider, provider_account_id: &str, notice: Option<&ProviderEvent>) -> Result<Option<Answer>, Error> {
    let came = Instant::now();
    let turn = {
        let deps = deps_in(&platform.seams)?;
        let mut readings = deps.readings.lock().unwrap_or_else(PoisonError::into_inner);
        readings.retain(|_, turn| Arc::strong_count(turn) > 1);
        readings.entry(format!("{}:{provider_account_id}", provider.id())).or_default().clone()
    };
    let mut last = turn.lock().await;
    if last.as_ref().is_none_or(|(began, _)| *began < came) {
        let began = Instant::now();
        *last = Some((began, read(platform, provider, provider_account_id).await.map_err(|error| error.to_string())));
    }
    let Some((_, reading)) = last.clone() else { return Ok(None) };
    let Some(Reading { account, type_, data }) = reading.map_err(Error::other)? else { return Ok(None) };
    let now = Standing::of(&data);
    let known = now.is_kept_in(&account);
    let stopped = type_ == "account.updated" && now.stopped();
    if notice.is_none() && type_ == "account.updated" && known && !stopped {
        return Ok(None);
    }
    let id = if stopped {
        format!("stopped_{}_{}_{}", st(&account, "id"), n(&account, "version") + i64::from(!known), now.why)
    } else {
        notice.map_or_else(|| format!("look_{}", madops_base::ids::new_id()), |notice| notice.id.clone())
    };
    hand_on(platform, provider, &st(&account, "id"), provider_account_id, &ProviderEvent { id, type_: type_.to_owned(), data }).await.map(Some)
}

pub async fn look(platform: &Platform, provider: &str, provider_account_id: &str) -> Result<(), Error> {
    let Some(provider) = deps_in(&platform.seams)?.provider(provider).await? else { return Ok(()) };
    match read_and_hand_on(platform, provider.as_ref(), provider_account_id, None).await? {
        Some(answer) if !answer.status().is_success() => Err(Error::other(format!("{provider_account_id} was read again but not updated: {}", answer.status()))),
        _ => Ok(()),
    }
}

pub fn look_soon(platform: &Platform, provider: &str, provider_account_id: &str) -> Result<(), Error> {
    let now = platform.now();
    {
        let deps = deps_in(&platform.seams)?;
        let mut looked = deps.looked.lock().unwrap_or_else(PoisonError::into_inner);
        looked.retain(|_, at| now - *at < SOON_MS);
        if looked.contains_key(provider_account_id) {
            return Ok(());
        }
        looked.insert(provider_account_id.to_owned(), now);
    }
    let (platform, provider, theirs) = (platform.clone(), provider.to_owned(), provider_account_id.to_owned());
    tokio::spawn(async move {
        if let Err(error) = look(&platform, &provider, &theirs).await {
            report_error(WORKER, &error.to_string());
        }
    });
    Ok(())
}

pub async fn look_at_all(platform: Platform) -> Result<(), Error> {
    let sql = "SELECT provider, provider_account_id FROM payments.accounts WHERE status <> 'disconnected' AND deleted_at IS NULL ORDER BY random()";
    for account in platform.database.system(|db| async move { sql_rows(&db, sql, &[]).await }).await? {
        if let Err(error) = look(&platform, &st(&account, "provider"), &st(&account, "provider_account_id")).await {
            report_error(WORKER, &error.to_string());
        }
    }
    Ok(())
}

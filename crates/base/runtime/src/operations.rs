// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use madops_base_core::context::OutsideAgain;
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_core::json::{canonical_json, stringify};
use madops_base_core::params;
use madops_base_core::tenant::TenantContext;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const DERIVED_OPERATION_TTL_MS: i64 = 10 * 60 * 1000;
pub const OPERATION_TTL_MS: i64 = 24 * 60 * 60 * 1000;
pub const OUTSIDE_LIMIT_SECONDS: f64 = 120.0;
pub const OPERATION_LEASE_MARGIN_MS: i64 = 30_000;

pub fn is_valid_operation_id(id: &str) -> bool {
    (8..=128).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b':' | b'-'))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OperationKey {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub principal_kind: String,
    pub principal_id: String,
    pub operation_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationState {
    Running,
    Done,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OperationRecord {
    pub tool: String,
    pub input_hash: String,
    pub state: OperationState,
    pub result: Option<Value>,
    pub entry_id: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub lease_until: Option<i64>,
    pub again: Option<String>,
    pub never: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OperationClaim {
    pub tool: String,
    pub input_hash: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub holder: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClaimResult {
    Claimed { took_over: bool },
    Existing(OperationRecord),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LeaseAgain {
    Again(String),
    Never(String),
    Unsaid,
}

pub fn again_text(again: OutsideAgain) -> &'static str {
    match again {
        OutsideAgain::Reads => "reads",
        OutsideAgain::KeptAnswers => "kept-answers",
        OutsideAgain::ChecksFirst => "checks-first",
    }
}

impl From<Option<&Result<OutsideAgain, String>>> for LeaseAgain {
    fn from(again: Option<&Result<OutsideAgain, String>>) -> Self {
        match again {
            None => LeaseAgain::Unsaid,
            Some(Ok(how)) => LeaseAgain::Again(again_text(*how).to_owned()),
            Some(Err(why)) => LeaseAgain::Never(why.clone()),
        }
    }
}

pub fn takes_over(existing: &OperationRecord, tool: &str, input_hash: &str, now: i64) -> bool {
    existing.state == OperationState::Running
        && existing.lease_until.is_some_and(|until| until <= now)
        && existing.again.is_some()
        && existing.tool == tool
        && existing.input_hash == input_hash
}

#[async_trait]
pub trait OperationStore: Send + Sync {
    async fn claim(&self, key: &OperationKey, record: &OperationClaim, tx: Option<&Db>) -> Result<ClaimResult, Error>;
    async fn complete(&self, key: &OperationKey, result: &Value, tx: Option<&Db>, entry_id: Option<&str>, holder: Option<&str>) -> Result<(), Error>;
    async fn release(&self, key: &OperationKey, tx: Option<&Db>) -> Result<(), Error>;
    async fn abandon(&self, _key: &OperationKey, _tx: Option<&Db>, _holder: Option<&str>) -> Result<(), Error> {
        Ok(())
    }
    fn leases(&self) -> bool {
        false
    }
    async fn lease(&self, _key: &OperationKey, _holder: &str, _until: i64, _again: &LeaseAgain, _tx: Option<&Db>) -> Result<bool, Error> {
        Ok(true)
    }
    async fn hold(&self, _key: &OperationKey, _holder: &str, _tx: Option<&Db>) -> Result<bool, Error> {
        Ok(true)
    }
    fn finds(&self) -> bool {
        false
    }
    async fn find(&self, _key: &OperationKey, _now: i64, _tx: Option<&Db>) -> Result<Option<OperationRecord>, Error> {
        Ok(None)
    }
}

pub fn operation_key(tenant: &TenantContext, operation_id: &str) -> OperationKey {
    OperationKey {
        account_id: tenant.account_id.clone(),
        sub_account_id: tenant.sub_account_id.clone(),
        principal_kind: tenant.principal.kind.as_str().to_owned(),
        principal_id: tenant.principal.id.clone(),
        operation_id: operation_id.to_owned(),
    }
}

pub fn operation_token(tenant: &TenantContext, operation_id: &str) -> String {
    let key = operation_key(tenant, operation_id);
    let parts = serde_json::json!([key.account_id, key.sub_account_id, key.principal_kind, key.principal_id, key.operation_id]);
    format!("madops/{}", sha256_hex(&canonical_json(&parts)))
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn hash_input(tool: &str, input: &Value) -> String {
    sha256_hex(&format!("{tool}\n{}", canonical_json(input)))
}

pub fn model_call(surface: &str, principal_kind: &str) -> bool {
    matches!(surface, "mcp" | "in-app-assistant") || madops_base_core::tenant::INTERNAL_AGENTS.iter().any(|kind| kind.as_str() == principal_kind) || principal_kind == "live-ai-agent"
}

pub fn derives_operation_id(surface: &str, principal_kind: &str) -> bool {
    model_call(surface, principal_kind)
}

pub fn derive_operation_id(tenant: &TenantContext, tool: &str, input: &Value) -> String {
    let principal = &tenant.principal;
    let seed = [
        tenant.account_id.as_str(),
        tenant.sub_account_id.as_deref().unwrap_or(""),
        principal.kind.as_str(),
        principal.id.as_str(),
        principal.on_behalf_of.as_deref().unwrap_or(""),
        tool,
        &canonical_json(input),
    ]
    .join("\n");
    format!("derived:{}", &sha256_hex(&seed)[..32])
}

#[derive(Default)]
pub struct MemoryOperationStore {
    records: Mutex<HashMap<OperationKey, (OperationRecord, Option<String>)>>,
}

impl MemoryOperationStore {
    pub fn size(&self) -> usize {
        self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len()
    }
}

#[async_trait]
impl OperationStore for MemoryOperationStore {
    async fn claim(&self, key: &OperationKey, record: &OperationClaim, _tx: Option<&Db>) -> Result<ClaimResult, Error> {
        let mut records = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let existing = records.get(key).map(|(r, _)| r.clone());
        let took_over = existing.as_ref().is_some_and(|e| takes_over(e, &record.tool, &record.input_hash, record.created_at));
        if let Some(existing) = existing {
            if existing.expires_at > record.created_at && !took_over {
                return Ok(ClaimResult::Existing(existing));
            }
        }
        records.insert(
            key.clone(),
            (
                OperationRecord {
                    tool: record.tool.clone(),
                    input_hash: record.input_hash.clone(),
                    state: OperationState::Running,
                    result: None,
                    entry_id: None,
                    created_at: record.created_at,
                    expires_at: record.expires_at,
                    lease_until: None,
                    again: None,
                    never: None,
                },
                record.holder.clone(),
            ),
        );
        Ok(ClaimResult::Claimed { took_over })
    }

    async fn complete(&self, key: &OperationKey, result: &Value, _tx: Option<&Db>, entry_id: Option<&str>, holder: Option<&str>) -> Result<(), Error> {
        let mut records = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(holder) = holder {
            let held = records.get(key).is_some_and(|(r, h)| r.state == OperationState::Running && h.as_deref() == Some(holder));
            if !held {
                return Err(Error::other("an operation was completed without its claim"));
            }
        }
        if let Some((existing, _)) = records.get(key).cloned() {
            records.insert(
                key.clone(),
                (
                    OperationRecord { state: OperationState::Done, result: Some(result.clone()), entry_id: entry_id.map(str::to_owned), lease_until: None, again: None, never: None, ..existing },
                    None,
                ),
            );
        }
        Ok(())
    }

    async fn release(&self, key: &OperationKey, _tx: Option<&Db>) -> Result<(), Error> {
        let mut records = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if records.get(key).is_some_and(|(record, _)| record.never.is_none()) {
            records.remove(key);
        }
        Ok(())
    }

    async fn abandon(&self, key: &OperationKey, _tx: Option<&Db>, holder: Option<&str>) -> Result<(), Error> {
        let mut records = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let held = records.get(key).is_some_and(|(r, h)| r.state == OperationState::Running && (holder.is_none() || h.as_deref() == holder));
        if held {
            records.remove(key);
        }
        Ok(())
    }

    fn leases(&self) -> bool {
        true
    }

    async fn lease(&self, key: &OperationKey, holder: &str, until: i64, again: &LeaseAgain, _tx: Option<&Db>) -> Result<bool, Error> {
        let mut records = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((existing, h)) = records.get(key).cloned() else { return Ok(false) };
        if existing.state != OperationState::Running || h.as_deref() != Some(holder) {
            return Ok(false);
        }
        let mut leased = OperationRecord { lease_until: Some(until), again: None, never: None, result: None, entry_id: None, ..existing };
        match again {
            LeaseAgain::Again(how) => leased.again = Some(how.clone()),
            LeaseAgain::Never(why) => leased.never = Some(why.clone()),
            LeaseAgain::Unsaid => {}
        }
        records.insert(key.clone(), (leased, h));
        Ok(true)
    }

    async fn hold(&self, key: &OperationKey, holder: &str, _tx: Option<&Db>) -> Result<bool, Error> {
        let records = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(records.get(key).is_some_and(|(r, h)| r.state == OperationState::Running && h.as_deref() == Some(holder)))
    }

    fn finds(&self) -> bool {
        true
    }

    async fn find(&self, key: &OperationKey, now: i64, _tx: Option<&Db>) -> Result<Option<OperationRecord>, Error> {
        let records = self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(records.get(key).map(|(r, _)| r.clone()).filter(|r| r.expires_at > now))
    }
}

fn key_kind(key: &OperationKey) -> &'static str {
    if key.sub_account_id.is_none() { "account" } else { "sub" }
}

fn key_where(key: &OperationKey) -> String {
    let sub = if key_kind(key) == "account" { "sub_account_id IS NULL AND $2::uuid IS NULL" } else { "sub_account_id = $2" };
    format!("account_id = $1 AND {sub} AND principal_kind = $3 AND principal_id = $4 AND operation_id = $5")
}

fn key_params(key: &OperationKey) -> Vec<Param> {
    params![key.account_id.as_str(), key.sub_account_id.clone(), key.principal_kind.as_str(), key.principal_id.as_str(), key.operation_id.as_str()].to_vec()
}

fn needs_transaction(tx: Option<&Db>) -> Result<&Db, Error> {
    tx.ok_or_else(|| Error::other("The Postgres operation store runs in the call's tenant transaction; give the runtime a database."))
}

async fn read(db: &Db, key: &OperationKey) -> Result<Option<OperationRecord>, Error> {
    let row = db
        .query_opt(
            &format!(
                "SELECT tool::text AS tool, input_hash::text AS input_hash, state::text AS state, result::jsonb AS result, entry_id::text AS entry_id,
             created_at::timestamptz AS created_at, expires_at::timestamptz AS expires_at,
             lease_until::timestamptz AS lease_until, again::text AS again, never_again::text AS never_again
           FROM tool_operations WHERE {}",
                key_where(key)
            ),
            &key_params(key),
        )
        .await?;
    let Some(row) = row else { return Ok(None) };
    let state = if row.string("state") == "done" { OperationState::Done } else { OperationState::Running };
    let created_at = row.ms("created_at").unwrap_or(0);
    let mut existing = OperationRecord {
        tool: row.string("tool"),
        input_hash: row.string("input_hash"),
        state,
        result: None,
        entry_id: None,
        created_at,
        expires_at: row.ms("expires_at").unwrap_or(0),
        lease_until: None,
        again: None,
        never: None,
    };
    if state == OperationState::Done {
        existing.result = Some(row.value("result"));
        existing.entry_id = row.str("entry_id");
    }
    if state == OperationState::Running {
        if let Some(lease) = row.ms("lease_until").filter(|lease| *lease > created_at) {
            existing.lease_until = Some(lease);
            existing.again = row.str("again");
            existing.never = row.str("never_again");
        }
    }
    Ok(Some(existing))
}

pub struct PostgresOperationStore;

#[async_trait]
impl OperationStore for PostgresOperationStore {
    async fn claim(&self, key: &OperationKey, record: &OperationClaim, tx: Option<&Db>) -> Result<ClaimResult, Error> {
        let db = needs_transaction(tx)?;
        let mut values = key_params(key);
        values.extend(params![record.tool.as_str(), record.input_hash.as_str(), record.created_at, record.expires_at, record.holder.clone()].iter().cloned());
        let claimed = db
            .query(
                "INSERT INTO tool_operations (account_id, sub_account_id, principal_kind, principal_id, operation_id,
           tool, input_hash, state, result, created_at, expires_at, holder)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'running', NULL, to_timestamp($8::float8 / 1000), to_timestamp($9::float8 / 1000), $10::uuid)
         ON CONFLICT ON CONSTRAINT tool_operations_key DO UPDATE
           SET tool = EXCLUDED.tool, input_hash = EXCLUDED.input_hash, state = 'running', result = NULL, entry_id = NULL,
               created_at = EXCLUDED.created_at, expires_at = EXCLUDED.expires_at, holder = EXCLUDED.holder, lease_until = NULL, never_again = NULL,
               again = CASE WHEN tool_operations.expires_at <= EXCLUDED.created_at THEN NULL ELSE tool_operations.again END
           WHERE tool_operations.expires_at <= EXCLUDED.created_at
              OR (tool_operations.state = 'running' AND tool_operations.lease_until <= EXCLUDED.created_at
                  AND tool_operations.lease_until > tool_operations.created_at AND tool_operations.again IS NOT NULL
                  AND tool_operations.tool = EXCLUDED.tool AND tool_operations.input_hash = EXCLUDED.input_hash)
         RETURNING (xmax <> 0 AND again IS NOT NULL) AS took_over",
                &values,
            )
            .await?;
        if claimed.len() == 1 {
            return Ok(ClaimResult::Claimed { took_over: claimed[0].bool("took_over") == Some(true) });
        }
        match read(db, key).await? {
            Some(existing) => Ok(ClaimResult::Existing(existing)),
            None => Err(Error::other("an operation conflicted on its key but cannot be read back")),
        }
    }

    async fn complete(&self, key: &OperationKey, result: &Value, tx: Option<&Db>, entry_id: Option<&str>, holder: Option<&str>) -> Result<(), Error> {
        let db = needs_transaction(tx)?;
        let mut values = key_params(key);
        values.extend(params![stringify(result), entry_id, holder].iter().cloned());
        let updated = db
            .execute(
                &format!(
                    "UPDATE tool_operations SET state = 'done', result = $6::jsonb, entry_id = $7::uuid, lease_until = NULL, again = NULL, never_again = NULL
               WHERE {} AND ($8::uuid IS NULL OR holder = $8::uuid)",
                    key_where(key)
                ),
                &values,
            )
            .await?;
        if updated != 1 {
            return Err(Error::other("an operation was completed without its claim"));
        }
        Ok(())
    }

    async fn release(&self, _key: &OperationKey, tx: Option<&Db>) -> Result<(), Error> {
        needs_transaction(tx)?;
        Ok(())
    }

    async fn abandon(&self, key: &OperationKey, tx: Option<&Db>, holder: Option<&str>) -> Result<(), Error> {
        let mut values = key_params(key);
        values.extend(params![holder].iter().cloned());
        needs_transaction(tx)?
            .execute(
                &format!(
                    "UPDATE tool_operations SET created_at = to_timestamp(0), expires_at = to_timestamp(1), lease_until = NULL, again = NULL, never_again = NULL
               WHERE {} AND state = 'running' AND ($6::uuid IS NULL OR holder = $6::uuid)",
                    key_where(key)
                ),
                &values,
            )
            .await?;
        Ok(())
    }

    fn leases(&self) -> bool {
        true
    }

    async fn lease(&self, key: &OperationKey, holder: &str, until: i64, again: &LeaseAgain, tx: Option<&Db>) -> Result<bool, Error> {
        let (again_text, never) = match again {
            LeaseAgain::Again(how) => (Some(how.clone()), None),
            LeaseAgain::Never(why) => (None, Some(why.clone())),
            LeaseAgain::Unsaid => (None, None),
        };
        let mut values = key_params(key);
        values.extend(params![holder, until, again_text, never].iter().cloned());
        let leased = needs_transaction(tx)?
            .execute(
                &format!(
                    "UPDATE tool_operations SET lease_until = to_timestamp($7::float8 / 1000), again = $8::text, never_again = $9::text
               WHERE {} AND state = 'running' AND holder = $6::uuid",
                    key_where(key)
                ),
                &values,
            )
            .await?;
        Ok(leased == 1)
    }

    async fn hold(&self, key: &OperationKey, holder: &str, tx: Option<&Db>) -> Result<bool, Error> {
        let mut values = key_params(key);
        values.extend(params![holder].iter().cloned());
        let held = needs_transaction(tx)?
            .execute(&format!("SELECT 1 FROM tool_operations WHERE {} AND state = 'running' AND holder = $6::uuid FOR UPDATE", key_where(key)), &values)
            .await?;
        Ok(held == 1)
    }

    fn finds(&self) -> bool {
        true
    }

    async fn find(&self, key: &OperationKey, now: i64, tx: Option<&Db>) -> Result<Option<OperationRecord>, Error> {
        Ok(read(needs_transaction(tx)?, key).await?.filter(|existing| existing.expires_at > now))
    }
}

pub async fn sweep_operations(db: &Db, now: Option<i64>, batch_size: Option<i64>) -> Result<i64, Error> {
    let batch_size = batch_size.unwrap_or(1000);
    let mut total = 0;
    loop {
        let row = db
            .query_opt(
                "WITH gone AS (
         DELETE FROM tool_operations WHERE ctid IN (
           SELECT ctid FROM tool_operations WHERE expires_at < coalesce(to_timestamp($1::float8 / 1000), now()) LIMIT $2)
         RETURNING result),
       sealed AS (
         DELETE FROM secrets.secrets WHERE purpose = 'tools.shown-once'
           AND id IN (SELECT (result->>'$shownOnce')::uuid FROM gone WHERE jsonb_typeof(result) = 'object' AND result ? '$shownOnce'))
       SELECT count(*)::text AS n FROM gone",
                params![now, batch_size],
            )
            .await?;
        let count = row.and_then(|r| r.str("n")).and_then(|n| n.parse::<i64>().ok()).unwrap_or(0);
        total += count;
        if count < batch_size {
            return Ok(total);
        }
    }
}

pub async fn sweep_attempts(db: &Db, now: Option<i64>, batch_size: Option<i64>) -> Result<i64, Error> {
    let batch_size = batch_size.unwrap_or(1000);
    let mut total = 0;
    loop {
        let count = db
            .execute(
                "DELETE FROM tool_attempts WHERE ctid IN (SELECT ctid FROM tool_attempts WHERE forget_at < coalesce(to_timestamp($1::float8 / 1000), now()) LIMIT $2)",
                params![now, batch_size],
            )
            .await? as i64;
        total += count;
        if count < batch_size {
            return Ok(total);
        }
    }
}

pub async fn sweep_inbound_requests(db: &Db) -> Result<u64, Error> {
    Ok(db
        .execute("DELETE FROM inbound_requests WHERE received_at < now() - interval '30 days' OR (status = 'rejected' AND received_at < now() - interval '1 day')", &[])
        .await?)
}

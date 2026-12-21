// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use madops_base::db::{Database, Db, DbError, Param, Row};
use madops_base::error::{Error, ToolError};
use serde_json::Value;

use crate::money::M;

#[derive(Clone, Debug)]
pub struct WalletRefusal {
    pub code: &'static str,
    pub message: String,
    pub detail: Vec<(String, String)>,
}

#[derive(Debug)]
pub enum Fail {
    Refusal(WalletRefusal),
    Retry(String),
    Error(Error),
}

impl Fail {
    pub fn other(message: impl Into<String>) -> Self {
        Self::Error(Error::other(message))
    }

    pub fn refusal(code: &'static str, message: impl Into<String>) -> Self {
        Self::Refusal(WalletRefusal { code, message: message.into(), detail: Vec::new() })
    }

    pub fn pg_code(&self) -> Option<String> {
        match self {
            Self::Error(error) => error.pg_code().map(str::to_owned),
            Self::Retry(_) => Some("40001".to_owned()),
            Self::Refusal(_) => None,
        }
    }

    pub fn cloned(&self) -> Self {
        match self {
            Self::Refusal(refusal) => Self::Refusal(refusal.clone()),
            Self::Retry(message) => Self::Retry(message.clone()),
            Self::Error(Error::Db(error)) => Self::Error(Error::Db(error.clone())),
            Self::Error(Error::Tool(error)) => Self::Error(Error::Tool(error.clone())),
            Self::Error(Error::Other(message)) => Self::Error(Error::Other(message.clone())),
            Self::Error(error) => Self::Error(Error::Other(error.to_string())),
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Refusal(refusal) => refusal.message.clone(),
            Self::Retry(message) => message.clone(),
            Self::Error(Error::Db(error)) => error.message().to_owned(),
            Self::Error(Error::Tool(error)) => error.message.clone(),
            Self::Error(Error::Other(message)) => message.clone(),
            Self::Error(error) => error.to_string(),
        }
    }

    pub fn refused(&self) -> Option<&WalletRefusal> {
        match self {
            Self::Refusal(refusal) => Some(refusal),
            _ => None,
        }
    }

    pub fn tool(&self) -> Option<&ToolError> {
        match self {
            Self::Error(Error::Tool(error)) => Some(error),
            _ => None,
        }
    }
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refusal(refusal) => write!(f, "{}", refusal.message),
            Self::Retry(message) => write!(f, "{message}"),
            Self::Error(error) => write!(f, "{error}"),
        }
    }
}

impl From<Error> for Fail {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}

impl From<DbError> for Fail {
    fn from(error: DbError) -> Self {
        Self::Error(Error::Db(error))
    }
}

impl From<ToolError> for Fail {
    fn from(error: ToolError) -> Self {
        Self::Error(Error::Tool(error))
    }
}

impl From<serde_json::Error> for Fail {
    fn from(error: serde_json::Error) -> Self {
        Self::Error(Error::other(error.to_string()))
    }
}

impl From<Fail> for Error {
    fn from(fail: Fail) -> Self {
        match fail {
            Fail::Error(error) => error,
            Fail::Retry(message) => Error::other(message),
            Fail::Refusal(refusal) => Error::other(refusal.message),
        }
    }
}

pub type R<T> = Result<T, Fail>;

enum Kind {
    System(Database),
    On { db: Db, made: AtomicUsize },
}

#[derive(Clone)]
pub struct Pool(Arc<Kind>);

impl Pool {
    pub fn system(database: Database) -> Self {
        Self(Arc::new(Kind::System(database)))
    }

    pub fn on(db: Db) -> Self {
        Self(Arc::new(Kind::On { db, made: AtomicUsize::new(0) }))
    }

    pub fn savepoints(&self) -> bool {
        matches!(*self.0, Kind::On { .. })
    }

    pub fn key(&self) -> usize {
        Arc::as_ptr(&self.0) as *const () as usize
    }

    pub fn database(&self) -> Option<&Database> {
        match &*self.0 {
            Kind::System(database) => Some(database),
            Kind::On { .. } => None,
        }
    }

    pub async fn query(&self, sql: &str, params: &[Param]) -> R<Vec<Row>> {
        match &*self.0 {
            Kind::System(database) => {
                let db = Database::borrow(&database.migrator).await?;
                Ok(db.query(sql, params).await?)
            }
            Kind::On { db, .. } => Ok(db.query(sql, params).await?),
        }
    }

    pub async fn execute(&self, sql: &str, params: &[Param]) -> R<u64> {
        match &*self.0 {
            Kind::System(database) => {
                let db = Database::borrow(&database.migrator).await?;
                Ok(db.execute(sql, params).await?)
            }
            Kind::On { db, .. } => Ok(db.execute(sql, params).await?),
        }
    }

    pub async fn db(&self) -> R<Db> {
        match &*self.0 {
            Kind::System(database) => Ok(Database::borrow(&database.migrator).await?),
            Kind::On { db, .. } => Ok(db.clone()),
        }
    }

    pub async fn first(&self, sql: &str, params: &[Param]) -> R<Option<Row>> {
        Ok(self.query(sql, params).await?.into_iter().next())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockKind {
    Operation,
    Account,
    Slice,
    SubWallet,
}

impl LockKind {
    fn rank(self) -> u8 {
        match self {
            Self::Operation => 0,
            Self::Account => 1,
            Self::Slice => 2,
            Self::SubWallet => 3,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Operation => "operation",
            Self::Account => "account",
            Self::Slice => "slice",
            Self::SubWallet => "sub_wallet",
        }
    }
}

struct TxInner {
    last: std::sync::Mutex<Option<(u8, String)>>,
    held: std::sync::Mutex<HashSet<String>>,
}

#[derive(Clone)]
pub struct Tx {
    pub db: Db,
    pub pool: Pool,
    inner: Arc<TxInner>,
}

impl Tx {
    fn new(db: Db, pool: Pool) -> Self {
        Self { db, pool, inner: Arc::new(TxInner { last: std::sync::Mutex::new(None), held: std::sync::Mutex::new(HashSet::new()) }) }
    }

    pub async fn q(&self, sql: &str, params: &[Param]) -> R<Vec<Row>> {
        Ok(self.db.query(sql, params).await?)
    }

    pub async fn execute(&self, sql: &str, params: &[Param]) -> R<u64> {
        Ok(self.db.execute(sql, params).await?)
    }

    pub async fn one(&self, sql: &str, params: &[Param]) -> R<Row> {
        match self.q(sql, params).await?.into_iter().next() {
            Some(row) => Ok(row),
            None => Err(Fail::other(format!("expected a row from: {}", sql.chars().take(80).collect::<String>()))),
        }
    }

    pub fn touch(&self, kind: LockKind, key: &str) -> R<()> {
        let rank = kind.rank();
        let id = format!("{rank}:{key}");
        let mut held = self.inner.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.contains(&id) {
            return Ok(());
        }
        let mut last = self.inner.last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((l_rank, l_key)) = last.as_ref() {
            if rank < *l_rank || (rank == *l_rank && madops_base::json::js_cmp(key, l_key) != std::cmp::Ordering::Greater) {
                return Err(Fail::other(format!("lock order broken: {} {key} after rank {l_rank} {l_key}", kind.name())));
            }
        }
        held.insert(id);
        *last = Some((rank, key.to_owned()));
        Ok(())
    }
}

const RETRYABLE: [&str; 3] = ["40P01", "40001", "55P03"];
const MAX_ATTEMPTS: u32 = 20;

fn wait_ms(attempt: u32) -> u64 {
    let most = 50f64.min(2f64.powi(attempt as i32));
    (rand::random::<f64>() * most) as u64
}

pub async fn with_tx<T, F, Fut>(pool: &Pool, work: F) -> R<T>
where
    F: Fn(Tx) -> Fut,
    Fut: std::future::Future<Output = R<T>>,
{
    let mut attempt = 0;
    loop {
        attempt += 1;
        let out = match &*pool.0 {
            Kind::System(database) => attempt_system(database, pool, &work).await,
            Kind::On { db, made } => attempt_savepoint(db, made, pool, &work).await,
        };
        match out {
            Ok(value) => return Ok(value),
            Err(error) => {
                let state = error.pg_code();
                if state.as_deref().is_some_and(|s| RETRYABLE.contains(&s)) && attempt < MAX_ATTEMPTS {
                    tokio::time::sleep(std::time::Duration::from_millis(wait_ms(attempt))).await;
                    continue;
                }
                return Err(error);
            }
        }
    }
}

async fn attempt_system<T, F, Fut>(database: &Database, pool: &Pool, work: &F) -> R<T>
where
    F: Fn(Tx) -> Fut,
    Fut: std::future::Future<Output = R<T>>,
{
    let db = Database::borrow(&database.migrator).await?;
    let run = async {
        db.begin("BEGIN").await?;
        db.batch("SET LOCAL lock_timeout = '5s'").await?;
        let tx = Tx::new(db.clone(), pool.clone());
        let value = work(tx).await?;
        db.batch("COMMIT").await?;
        Ok::<T, Fail>(value)
    };
    match run.await {
        Ok(value) => {
            db.release(false).await;
            Ok(value)
        }
        Err(error) => {
            let state = error.pg_code();
            let mut broken = state.as_deref().is_some_and(|s| s.starts_with("08") || s.starts_with("57P"));
            if db.batch("ROLLBACK").await.is_err() {
                broken = true;
            }
            db.release(broken).await;
            Err(error)
        }
    }
}

async fn attempt_savepoint<T, F, Fut>(db: &Db, made: &AtomicUsize, pool: &Pool, work: &F) -> R<T>
where
    F: Fn(Tx) -> Fut,
    Fut: std::future::Future<Output = R<T>>,
{
    let name = format!("wallet_tx_{}", made.fetch_add(1, Ordering::SeqCst) + 1);
    db.batch(&format!("SAVEPOINT {name}")).await?;
    let run = async {
        db.batch("SET LOCAL lock_timeout = '5s'").await?;
        let tx = Tx::new(db.clone(), pool.clone());
        let value = work(tx).await?;
        db.batch(&format!("RELEASE SAVEPOINT {name}")).await?;
        Ok::<T, Fail>(value)
    };
    match run.await {
        Ok(value) => Ok(value),
        Err(error) => {
            let _ = db.batch(&format!("ROLLBACK TO SAVEPOINT {name}")).await;
            let _ = db.batch(&format!("RELEASE SAVEPOINT {name}")).await;
            Err(error)
        }
    }
}

pub fn m(row: &Row, column: &str) -> M {
    match row.value(column) {
        Value::String(text) => crate::money::parse_m(&text),
        Value::Number(n) => n.as_i64().map(M::from).unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as M),
        _ => 0,
    }
}

pub fn m_opt(row: &Row, column: &str) -> Option<M> {
    match row.value(column) {
        Value::Null => None,
        _ => Some(m(row, column)),
    }
}

pub fn text(row: &Row, column: &str) -> String {
    row.string(column)
}

pub fn opt(row: &Row, column: &str) -> Option<String> {
    row.str(column)
}

pub fn int(row: &Row, column: &str) -> i64 {
    row.i64(column).unwrap_or(0)
}

pub fn flag(row: &Row, column: &str) -> bool {
    row.bool(column) == Some(true)
}

pub fn pm(value: M) -> Param {
    Param::Text(value.to_string())
}

pub fn pm_opt(value: Option<M>) -> Param {
    value.map_or(Param::Null, pm)
}

pub fn at(ms: i64) -> Param {
    Param::Text(madops_base::json::iso_ms(ms))
}

pub fn nulls(items: &[Option<String>]) -> Param {
    Param::from(Value::Array(items.iter().map(|x| x.clone().map_or(Value::Null, Value::String)).collect()))
}

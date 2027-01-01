// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::BytesMut;
use chrono::{DateTime, Utc};
use deadpool_postgres::{Manager, ManagerConfig, Object, Pool, RecyclingMethod, TimeoutType};
use fallible_iterator::FallibleIterator;
use postgres_protocol::types as wire;
use serde_json::{Map, Value};
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout, timeout_at};
use tokio_postgres::types::{FromSql, Format, IsNull, Kind, ToSql, Type, to_sql_checked};
use tokio_postgres::NoTls;
use uuid::Uuid;

use crate::error::Error;
#[cfg(feature = "harness")]
use crate::harness::RuntimeFault;
use crate::ids::is_uuid;
use crate::json::{iso_ms, normalize_numbers, num};
use crate::tenant::TenantContext;

pub const NO_CONNECTION: &str = "53300";
pub const CONFLICT: &str = "40001";
const WAITS_TURN: &str = "MDT01";

#[derive(Clone, Debug)]
pub struct DbError {
    code: Option<String>,
    message: String,
    table: Option<String>,
    constraint: Option<String>,
    detail: Option<String>,
    tenant_access: bool,
}

impl DbError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { code: None, message: message.into(), table: None, constraint: None, detail: None, tenant_access: false }
    }

    pub fn tenant_access(message: impl Into<String>) -> Self {
        Self { tenant_access: true, ..Self::new(message) }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self { code: Some(CONFLICT.to_owned()), ..Self::new(message) }
    }

    pub(crate) fn waits_turn() -> Self {
        Self { code: Some(WAITS_TURN.to_owned()), ..Self::new("Too many calls wait for a payment provider.") }
    }

    pub(crate) fn is_waiting_turn(&self) -> bool {
        self.code() == Some(WAITS_TURN)
    }

    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn table(&self) -> Option<&str> {
        self.table.as_deref()
    }

    pub fn constraint(&self) -> Option<&str> {
        self.constraint.as_deref()
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    pub fn is_tenant_access(&self) -> bool {
        self.tenant_access
    }

    fn refused(self) -> Self {
        if self.code.as_deref() == Some("42501") { Self { tenant_access: true, ..self } } else { self }
    }
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<tokio_postgres::Error> for DbError {
    fn from(error: tokio_postgres::Error) -> Self {
        match error.as_db_error() {
            Some(db) => Self {
                code: Some(db.code().code().to_owned()),
                message: db.message().to_owned(),
                table: db.table().map(|table| db.schema().map_or_else(|| table.to_owned(), |schema| format!("{schema}.{table}"))),
                constraint: db.constraint().map(str::to_owned),
                detail: db.detail().map(str::to_owned),
                tenant_access: false,
            },
            None => Self::new(error.to_string()),
        }
    }
}

impl From<deadpool_postgres::PoolError> for DbError {
    fn from(error: deadpool_postgres::PoolError) -> Self {
        match error {
            deadpool_postgres::PoolError::Backend(inner) => inner.into(),
            deadpool_postgres::PoolError::Timeout(stage) => Self {
                code: Some(NO_CONNECTION.to_owned()),
                ..Self::new(match stage {
                    TimeoutType::Wait => "Timed out waiting for a free database connection.",
                    TimeoutType::Create => "Timed out connecting to the database.",
                    TimeoutType::Recycle => "Timed out recycling a database connection.",
                })
            },
            other => Self::new(other.to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Param {
    Null,
    Text(String),
}

impl Param {
    pub fn json(value: &Value) -> Self {
        Self::Text(serde_json::to_string(value).unwrap_or_default())
    }

    pub fn from_value(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Text(b.to_string()),
            Value::Number(n) => Self::Text(js_number_text(n)),
            Value::String(s) => Self::Text(s.clone()),
            Value::Array(items) => Self::Text(array_literal(items)),
            Value::Object(_) => Self::json(value),
        }
    }

    pub fn bytea(bytes: &[u8]) -> Self {
        let mut text = String::with_capacity(2 + bytes.len() * 2);
        text.push_str("\\x");
        for b in bytes {
            text.push_str(&format!("{b:02x}"));
        }
        Param::Text(text)
    }

    pub fn array<T: AsRef<str>>(items: &[T]) -> Self {
        Self::Text(array_literal(&items.iter().map(|s| Value::String(s.as_ref().to_owned())).collect::<Vec<_>>()))
    }
}

fn js_number_text(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    let f = n.as_f64().unwrap_or(0.0);
    if f.fract() == 0.0 && f.abs() < 1e21 { format!("{f:.0}") } else { f.to_string() }
}

fn array_literal(items: &[Value]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|item| match item {
            Value::Null => "NULL".to_owned(),
            Value::Array(inner) => array_literal(inner),
            other => {
                let text = match Param::from_value(other) {
                    Param::Text(t) => t,
                    Param::Null => String::new(),
                };
                format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect();
    format!("{{{}}}", parts.join(","))
}

impl ToSql for Param {
    fn to_sql(&self, _ty: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match self {
            Self::Null => Ok(IsNull::Yes),
            Self::Text(text) => {
                out.extend_from_slice(text.as_bytes());
                Ok(IsNull::No)
            }
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    fn encode_format(&self, _ty: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

macro_rules! text_param {
    ($($t:ty),*) => {$(
        impl From<$t> for Param {
            fn from(value: $t) -> Self { Self::Text(value.to_string()) }
        }
    )*};
}

text_param!(&str, String, &String, i16, i32, i64, u32, u64, usize, bool, Uuid, &Uuid);

impl From<f64> for Param {
    fn from(value: f64) -> Self {
        Self::from_value(&num(value))
    }
}

impl From<Value> for Param {
    fn from(value: Value) -> Self {
        Self::from_value(&value)
    }
}

impl From<&Value> for Param {
    fn from(value: &Value) -> Self {
        Self::from_value(value)
    }
}

impl From<DateTime<Utc>> for Param {
    fn from(value: DateTime<Utc>) -> Self {
        Self::Text(crate::json::iso(value))
    }
}

impl From<Vec<String>> for Param {
    fn from(value: Vec<String>) -> Self {
        Self::array(&value)
    }
}

impl From<&[String]> for Param {
    fn from(value: &[String]) -> Self {
        Self::array(value)
    }
}

impl From<&Vec<String>> for Param {
    fn from(value: &Vec<String>) -> Self {
        Self::array(value)
    }
}

impl From<&[&str]> for Param {
    fn from(value: &[&str]) -> Self {
        Self::array(value)
    }
}

impl<T: Into<Param>> From<Option<T>> for Param {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}

#[macro_export]
macro_rules! params {
    () => { &[] as &[$crate::db::Param] };
    ($($value:expr),+ $(,)?) => { &[$($crate::db::Param::from($value)),+] as &[$crate::db::Param] };
}

struct Raw<'a>(&'a [u8]);

impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(_ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(raw))
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

const PG_EPOCH_MS: i64 = 946_684_800_000;

fn numeric_text(raw: &[u8]) -> Option<String> {
    let word = |i: usize| -> Option<i16> { raw.get(i..i + 2).map(|b| i16::from_be_bytes([b[0], b[1]])) };
    let ndigits = usize::try_from(word(0)?).ok()?;
    let weight = i32::from(word(2)?);
    let sign = u16::from_be_bytes([*raw.get(4)?, *raw.get(5)?]);
    let dscale = usize::try_from(word(6)?).ok()?;
    if sign == 0xC000 {
        return Some("NaN".to_owned());
    }
    if sign == 0xD000 {
        return Some("Infinity".to_owned());
    }
    if sign == 0xF000 {
        return Some("-Infinity".to_owned());
    }
    let digits: Vec<i16> = (0..ndigits).map(|i| word(8 + i * 2)).collect::<Option<Vec<_>>>()?;
    let mut int_part = String::new();
    if weight < 0 {
        int_part.push('0');
    } else {
        for i in 0..=weight {
            let d = digits.get(usize::try_from(i).ok()?).copied().unwrap_or(0);
            if int_part.is_empty() { int_part.push_str(&d.to_string()) } else { int_part.push_str(&format!("{d:04}")) }
        }
    }
    let mut frac = String::new();
    let mut i = weight + 1;
    while frac.len() < dscale {
        let d = if i < 0 { 0 } else { digits.get(usize::try_from(i).ok()?).copied().unwrap_or(0) };
        frac.push_str(&format!("{d:04}"));
        i += 1;
    }
    frac.truncate(dscale);
    let mut out = String::new();
    if sign == 0x4000 {
        out.push('-');
    }
    out.push_str(&int_part);
    if dscale > 0 {
        out.push('.');
        out.push_str(&frac);
    }
    Some(out)
}

fn text_like(ty: &Type) -> bool {
    matches!(*ty, Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN | Type::CHAR)
        || matches!(ty.kind(), Kind::Enum(_))
        || ty.name() == "citext"
}

fn readable(ty: &Type) -> bool {
    match ty.kind() {
        Kind::Array(member) | Kind::Domain(member) => readable(member),
        _ => {
            text_like(ty)
                || matches!(
                    *ty,
                    Type::BOOL | Type::INT2 | Type::INT4 | Type::INT8 | Type::OID | Type::FLOAT4 | Type::FLOAT8 | Type::NUMERIC | Type::UUID
                        | Type::JSON | Type::JSONB | Type::TIMESTAMPTZ | Type::TIMESTAMP | Type::DATE | Type::TIME | Type::BYTEA | Type::INET | Type::CIDR | Type::VOID
                )
        }
    }
}

fn decode(ty: &Type, raw: Option<&[u8]>) -> Value {
    let Some(raw) = raw else { return Value::Null };
    if let Kind::Array(member) = ty.kind() {
        return match wire::array_from_sql(raw) {
            Ok(array) => {
                let values: Vec<Option<&[u8]>> = array.values().collect().unwrap_or_default();
                Value::Array(values.into_iter().map(|v| decode(member, v)).collect())
            }
            Err(_) => Value::Null,
        };
    }
    if let Kind::Domain(base) = ty.kind() {
        return decode(base, Some(raw));
    }
    let text = || Value::String(String::from_utf8_lossy(raw).into_owned());
    match *ty {
        Type::BOOL => wire::bool_from_sql(raw).map(Value::Bool).unwrap_or(Value::Null),
        Type::INT2 => wire::int2_from_sql(raw).map(|v| Value::from(i64::from(v))).unwrap_or(Value::Null),
        Type::INT4 => wire::int4_from_sql(raw).map(|v| Value::from(i64::from(v))).unwrap_or(Value::Null),
        Type::OID => wire::oid_from_sql(raw).map(|v| Value::from(u64::from(v))).unwrap_or(Value::Null),
        Type::INT8 => wire::int8_from_sql(raw).map(|v| Value::String(v.to_string())).unwrap_or(Value::Null),
        Type::FLOAT4 => wire::float4_from_sql(raw).map(|v| num(f64::from(v))).unwrap_or(Value::Null),
        Type::FLOAT8 => wire::float8_from_sql(raw).map(num).unwrap_or(Value::Null),
        Type::NUMERIC => numeric_text(raw).map_or(Value::Null, Value::String),
        Type::UUID => wire::uuid_from_sql(raw).map(|b| Value::String(Uuid::from_bytes(b).to_string())).unwrap_or(Value::Null),
        Type::JSON => serde_json::from_slice(raw).map(normalize_numbers).unwrap_or(Value::Null),
        Type::JSONB => raw.split_first().and_then(|(_, rest)| serde_json::from_slice(rest).ok()).map(normalize_numbers).unwrap_or(Value::Null),
        Type::TIME => wire::time_from_sql(raw).map(|us| Value::String(time_text(us))).unwrap_or(Value::Null),
        Type::INET | Type::CIDR => wire::inet_from_sql(raw).map(|inet| Value::String(inet_text(&inet, *ty == Type::CIDR))).unwrap_or(Value::Null),
        Type::VOID => Value::String(String::new()),
        Type::TIMESTAMPTZ | Type::TIMESTAMP => wire::timestamp_from_sql(raw)
            .map(|us| Value::String(iso_ms(us.div_euclid(1000) + PG_EPOCH_MS)))
            .unwrap_or(Value::Null),
        Type::DATE => wire::date_from_sql(raw)
            .map(|days| Value::String(iso_ms(i64::from(days) * 86_400_000 + PG_EPOCH_MS)))
            .unwrap_or(Value::Null),
        Type::BYTEA => serde_json::json!({ "type": "Buffer", "data": raw }),
        _ if text_like(ty) => text(),
        _ => Value::Null,
    }
}

fn time_text(us: i64) -> String {
    let secs = us.div_euclid(1_000_000);
    let frac = us.rem_euclid(1_000_000);
    let base = format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60);
    if frac == 0 { base } else { format!("{base}.{}", format!("{frac:06}").trim_end_matches('0')) }
}

fn inet_text(inet: &wire::Inet, cidr: bool) -> String {
    let addr = inet.addr();
    let full = if addr.is_ipv4() { 32 } else { 128 };
    if inet.netmask() == full && !cidr { addr.to_string() } else { format!("{addr}/{}", inet.netmask()) }
}

pub struct Row(tokio_postgres::Row);

impl Row {
    pub fn inner(&self) -> &tokio_postgres::Row {
        &self.0
    }

    pub fn has(&self, column: &str) -> bool {
        self.0.columns().iter().any(|c| c.name() == column)
    }

    pub fn value(&self, column: &str) -> Value {
        let Some(index) = self.0.columns().iter().position(|c| c.name() == column) else { return Value::Null };
        self.at(index)
    }

    pub fn at(&self, index: usize) -> Value {
        let Some(col) = self.0.columns().get(index) else { return Value::Null };
        match self.0.try_get::<_, Option<Raw<'_>>>(index) {
            Ok(raw) => decode(col.type_(), raw.map(|r| r.0)),
            Err(_) => Value::Null,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        for (index, col) in self.0.columns().iter().enumerate() {
            out.insert(col.name().to_owned(), self.at(index));
        }
        Value::Object(out)
    }

    pub fn str(&self, column: &str) -> Option<String> {
        match self.value(column) {
            Value::String(s) => Some(s),
            Value::Null => None,
            other => Some(other.to_string()),
        }
    }

    pub fn string(&self, column: &str) -> String {
        self.str(column).unwrap_or_default()
    }

    pub fn i64(&self, column: &str) -> Option<i64> {
        match self.value(column) {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
            Value::String(s) => s.parse::<f64>().ok().map(|f| f as i64),
            _ => None,
        }
    }

    pub fn f64(&self, column: &str) -> Option<f64> {
        match self.value(column) {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.parse::<f64>().ok(),
            _ => None,
        }
    }

    pub fn bool(&self, column: &str) -> Option<bool> {
        self.value(column).as_bool()
    }

    pub fn ms(&self, column: &str) -> Option<i64> {
        let index = self.0.columns().iter().position(|c| c.name() == column)?;
        let raw = self.0.try_get::<_, Option<Raw<'_>>>(index).ok()??;
        match *self.0.columns()[index].type_() {
            Type::TIMESTAMPTZ | Type::TIMESTAMP => wire::timestamp_from_sql(raw.0).ok().map(|us| us.div_euclid(1000) + PG_EPOCH_MS),
            Type::DATE => wire::date_from_sql(raw.0).ok().map(|d| i64::from(d) * 86_400_000 + PG_EPOCH_MS),
            _ => None,
        }
    }

    pub fn get<'a, T: FromSql<'a>>(&'a self, column: &str) -> Result<T, DbError> {
        self.0.try_get(column).map_err(DbError::from)
    }
}

const CONNECTION_WAIT: Duration = Duration::from_secs(3);

struct Inner {
    conn: Mutex<Option<Object>>,
    each_from: Option<Pool>,
    open: AtomicBool,
    marks: std::sync::Mutex<Vec<&'static str>>,
}

pub type ReleaseHook = Arc<dyn Fn() + Send + Sync>;

static ON_RELEASED: std::sync::RwLock<Vec<(&'static str, ReleaseHook)>> = std::sync::RwLock::new(Vec::new());

pub const OUTBOX_CHANGES: &str = "outbox";

pub fn on_released(mark: &'static str, hook: ReleaseHook) {
    ON_RELEASED.write().unwrap_or_else(std::sync::PoisonError::into_inner).push((mark, hook));
}

pub fn on_changes_released(hook: fn()) {
    on_released(OUTBOX_CHANGES, Arc::new(hook));
}

impl Drop for Inner {
    fn drop(&mut self) {
        if self.open.load(Ordering::SeqCst) {
            if let Some(conn) = self.conn.get_mut().take() {
                drop(Object::take(conn));
            }
        }
    }
}

#[derive(Clone)]
pub struct ConnectionId(std::sync::Weak<Inner>);

impl PartialEq for ConnectionId {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

#[cfg(feature = "harness")]
async fn observe_query(
    bridge: &dyn crate::harness::HarnessBridge,
    conn: &Object,
    sql: &str,
    params: &[Param],
    types: &[Type],
    rows: &[Row],
) -> Result<(), DbError> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut id = DefaultHasher::new();
    Arc::as_ptr(&conn.statement_cache).hash(&mut id);
    Object::id(conn).hash(&mut id);
    let values: Vec<_> = params.iter().zip(types).map(|(param, ty)| match param {
        Param::Null => Value::Null,
        Param::Text(text) if matches!(ty.kind(), Kind::Array(_)) => serde_json::json!({ "array": ty.oid(), "text": text }),
        Param::Text(text) => Value::String(text.clone()),
    }).collect();
    let query = serde_json::json!({
        "connection": id.finish().to_string(), "sql": sql, "values": values,
        "rows": rows.iter().map(Row::to_json).collect::<Vec<_>>(),
    });
    let result = bridge.post("runtime/query", &query).await.map_err(|e| DbError::new(e.to_string()))?;
    if let Some(message) = result["error"].as_str() {
        return Err(DbError { code: result["code"].as_str().map(str::to_owned), ..DbError::new(message) });
    }
    Ok(())
}

#[derive(Clone)]
pub struct Db {
    cell: Arc<std::sync::RwLock<Arc<Inner>>>,
    query_timeout: Duration,
}

impl Db {
    fn new(conn: Object) -> Self {
        Self::of(Inner { conn: Mutex::new(Some(conn)), each_from: None, open: AtomicBool::new(false), marks: std::sync::Mutex::new(Vec::new()) })
    }

    fn of(inner: Inner) -> Self {
        Self { cell: Arc::new(std::sync::RwLock::new(Arc::new(inner))), query_timeout: Duration::from_secs(65) }
    }

    pub fn with_query_timeout(mut self, duration: Duration) -> Self {
        self.query_timeout = duration;
        self
    }

    fn current(&self) -> Arc<Inner> {
        self.cell.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    #[doc(hidden)]
    pub fn unbound() -> Self {
        Self::of(Inner { conn: Mutex::new(None), each_from: None, open: AtomicBool::new(false), marks: std::sync::Mutex::new(Vec::new()) })
    }

    pub fn each_query(pool: &Pool) -> Self {
        Self::of(Inner { conn: Mutex::new(None), each_from: Some(pool.clone()), open: AtomicBool::new(false), marks: std::sync::Mutex::new(Vec::new()) })
    }

    #[doc(hidden)]
    pub fn bind(&self, to: &Db) {
        let target = to.current();
        *self.cell.write().unwrap_or_else(std::sync::PoisonError::into_inner) = target;
    }

    #[doc(hidden)]
    pub fn unbind(&self) {
        *self.cell.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(Inner { conn: Mutex::new(None), each_from: None, open: AtomicBool::new(false), marks: std::sync::Mutex::new(Vec::new()) });
    }

    pub fn is_bound(&self) -> bool {
        self.current().open.load(Ordering::SeqCst)
    }

    async fn on_connection<T>(&self, run: impl AsyncFnOnce(&Object) -> Result<T, DbError>) -> Result<T, DbError> {
        let inner = self.current();
        if let Some(pool) = &inner.each_from {
            let conn = pool.get().await?;
            return match timeout(self.query_timeout, run(&conn)).await {
                Ok(result) => result,
                Err(_) => {
                    drop(Object::take(conn));
                    Err(DbError::new("Timed out waiting for the database to respond."))
                }
            };
        }
        let mut guard = timeout(CONNECTION_WAIT, inner.conn.lock()).await
            .map_err(|_| DbError::new("Timed out waiting for the database connection."))?;
        let conn = guard.as_ref().ok_or_else(|| DbError::new("This database connection was already given back."))?;
        match timeout(self.query_timeout, run(conn)).await {
            Ok(result) => result,
            Err(_) => {
                if let Some(conn) = guard.take() {
                    drop(Object::take(conn));
                }
                Err(DbError::new("Timed out waiting for the database to respond."))
            }
        }
    }

    pub async fn query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, DbError> {
        #[cfg(feature = "harness")]
        let Some(sql) = RuntimeFault::active().query(sql) else { return Ok(Vec::new()) };
        self.on_connection(async |conn| {
            let statement = if sql.split_ascii_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case("FETCH")) {
                conn.prepare(sql).await?
            } else {
                conn.prepare_cached(sql).await?
            };
            for column in statement.columns() {
                if !readable(column.type_()) {
                    return Err(DbError::new(format!("Column {} has type {}, which rows do not read; cast it in the query.", column.name(), column.type_().name())));
                }
            }
            let refs: Vec<&(dyn ToSql + Sync)> = params.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
            #[cfg(feature = "harness")]
            let observer = crate::harness::sql_observer();
            #[cfg(feature = "harness")]
            let erasure = sql.contains("SELECT erased_at, completed_at, kept FROM contact_erasures")
                || sql.contains("public.contact_erasure_recorded(");
            #[cfg(feature = "harness")]
            if erasure && let Some(bridge) = observer {
                observe_query(bridge, conn, sql, params, statement.params(), &[]).await?;
            }
            let rows = if sql.as_bytes().windows(2).any(|w| w[1] == b'*' && w[0] != b'(') {
                conn.query_typed(sql, &refs.into_iter().zip(statement.params().iter().cloned()).collect::<Vec<_>>()).await?
            } else {
                conn.query(&statement, &refs).await?
            };
            let rows: Vec<_> = rows.into_iter().map(Row).collect();
            #[cfg(feature = "harness")]
            if !erasure && let Some(bridge) = observer {
                observe_query(bridge, conn, sql, params, statement.params(), &rows).await?;
            }
            #[cfg(feature = "harness")]
            if RuntimeFault::active() == RuntimeFault::PauseRecordRead && sql.contains("AS follower_ids") && sql.contains("FROM records r") {
                crate::harness::probe("runtime/record-read").await?;
            }
            #[cfg(feature = "harness")]
            if RuntimeFault::active() == RuntimeFault::UnlockDomains && sql.contains("c.domain = $3") {
                conn.batch_execute("SELECT pg_sleep(1.5)").await?;
            }
            Ok(rows)
        }).await
    }

    pub async fn query_opt(&self, sql: &str, params: &[Param]) -> Result<Option<Row>, DbError> {
        Ok(self.query(sql, params).await?.into_iter().next())
    }

    pub async fn execute(&self, sql: &str, params: &[Param]) -> Result<u64, DbError> {
        #[cfg(feature = "harness")]
        if sql.contains("UPDATE sites_generations") && sql.contains("{claim,until}") {
            crate::harness::probe("runtime/renew-claim").await?;
        }
        self.on_connection(async |conn| {
            let statement = conn.prepare_cached(sql).await?;
            let refs: Vec<&(dyn ToSql + Sync)> = params.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
            Ok(conn.execute(&statement, &refs).await?)
        }).await
    }

    pub async fn batch(&self, sql: &str) -> Result<(), DbError> {
        #[cfg(feature = "harness")]
        if RuntimeFault::active() == RuntimeFault::KeepFailedWrites && sql.starts_with("ROLLBACK TO SAVEPOINT nested_") {
            return Ok(());
        }
        self.on_connection(async |conn| {
            #[cfg(feature = "harness")]
            if let Some(bridge) = crate::harness::sql_observer() {
                observe_query(bridge, conn, sql, &[], &[], &[]).await?;
            }
            conn.batch_execute(sql).await?;
            Ok(())
        }).await
    }

    async fn give_back(&self, broken: bool) {
        let inner = self.current();
        let taken = inner.conn.lock().await.take();
        inner.open.store(false, Ordering::SeqCst);
        if let Some(conn) = taken {
            if broken {
                let _ = Object::take(conn);
            }
        }
        let marks = std::mem::take(&mut *inner.marks.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if !marks.is_empty() {
            let hooks: Vec<ReleaseHook> = ON_RELEASED.read().unwrap_or_else(std::sync::PoisonError::into_inner).iter().filter(|(mark, _)| marks.contains(mark)).map(|(_, hook)| hook.clone()).collect();
            for hook in hooks {
                hook();
            }
        }
    }

    pub async fn release(&self, broken: bool) {
        self.give_back(broken).await;
    }

    pub fn mark(&self, mark: &'static str) {
        let inner = self.current();
        let mut marks = inner.marks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !marks.contains(&mark) {
            marks.push(mark);
        }
    }

    pub fn mark_changed(&self) {
        self.mark(OUTBOX_CHANGES);
    }

    pub async fn begin(&self, sql: &str) -> Result<(), DbError> {
        if self.current().each_from.is_some() {
            return Err(DbError::new("A transaction needs one connection of its own."));
        }
        self.current().open.store(true, Ordering::SeqCst);
        self.batch(sql).await
    }

    pub fn connection_id(&self) -> ConnectionId {
        ConnectionId(Arc::downgrade(&self.current()))
    }
}

#[derive(Clone, Debug, Default)]
pub struct TxOptions {
    pub snapshot: bool,
    pub on_side: bool,
    pub request_host: Option<String>,
}

tokio::task_local! {
    pub static REQUEST_HOST: Option<String>;
}

pub fn request_host() -> Option<String> {
    REQUEST_HOST.try_with(Clone::clone).ok().flatten()
}

impl TxOptions {
    pub fn on_request() -> Self {
        Self { request_host: request_host(), ..Self::default() }
    }
}

#[derive(Clone)]
pub struct Database {
    pub app: Pool,
    pub migrator: Pool,
    pub side: Pool,
    pub health: Pool,
}

pub fn pool(url: &str, size: usize, application_name: &str) -> Result<Pool, DbError> {
    pool_waiting(url, size, application_name, CONNECTION_WAIT)
}

pub fn pool_waiting(url: &str, size: usize, application_name: &str, wait: Duration) -> Result<Pool, DbError> {
    let mut config: tokio_postgres::Config = url.parse().map_err(DbError::from)?;
    config.application_name(application_name);
    let given = config.get_options().map_or(String::new(), |options| format!("{options} "));
    config.options(format!("{given}-c jit=off"));
    let manager = Manager::from_config(config, NoTls, ManagerConfig { recycling_method: RecyclingMethod::Fast });
    Pool::builder(manager)
        .max_size(size)
        .runtime(deadpool_postgres::Runtime::Tokio1)
        .wait_timeout(Some(wait))
        .create_timeout(Some(wait.min(CONNECTION_WAIT)))
        .recycle_timeout(Some(wait.min(CONNECTION_WAIT)))
        .build()
        .map_err(|e| DbError::new(e.to_string()))
}

const ENTER: &str = "SELECT tenancy.enter($1::uuid, $2::uuid, $3, $4, $5, $6::uuid)";
const ENTER_REQUEST: &str = "SELECT tenancy.enter($1::uuid, $2::uuid, $3, $4, $5, $6::uuid), set_config('mados.request_host', $7, true)";

fn check_context(tenant: &TenantContext) -> Result<(), DbError> {
    if !is_uuid(&tenant.account_id) {
        return Err(DbError::tenant_access(format!("accountId must be a UUID, got {}", tenant.account_id)));
    }
    if let Some(sub) = &tenant.sub_account_id {
        if !is_uuid(sub) {
            return Err(DbError::tenant_access(format!("subAccountId must be a UUID or null, got {sub}")));
        }
    }
    if let Some(brand) = &tenant.brand_id {
        if !is_uuid(brand) {
            return Err(DbError::tenant_access(format!("brandId must be a UUID, got {brand}")));
        }
    }
    if tenant.principal.id.is_empty() {
        return Err(DbError::tenant_access("a principal needs an id"));
    }
    Ok(())
}

pub async fn enter(db: &Db, tenant: &TenantContext, request_host: Option<&str>) -> Result<(), DbError> {
    let base = [
        Param::from(tenant.account_id.as_str()),
        Param::from(tenant.sub_account_id.clone()),
        Param::from(tenant.principal.kind.as_str()),
        Param::from(tenant.principal.id.as_str()),
        Param::from(tenant.principal.on_behalf_of.clone()),
        Param::from(tenant.brand_id.clone()),
    ];
    let result = match request_host {
        None => db.query(ENTER, &base).await,
        Some(host) => {
            let mut all = base.to_vec();
            all.push(Param::from(host));
            db.query(ENTER_REQUEST, &all).await
        }
    };
    result.map(|_| ()).map_err(DbError::refused)
}

impl Database {
    pub fn new(app: Pool, migrator: Pool, side: Pool) -> Self {
        Self { health: app.clone(), app, migrator, side }
    }

    pub async fn reachable(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        let Ok(Ok(client)) = timeout_at(deadline, self.health.get()).await else { return false };
        if matches!(timeout_at(deadline, client.simple_query("SELECT 1")).await, Ok(Ok(_))) {
            return true;
        }
        drop(Object::take(client));
        false
    }

    pub async fn migrated(&self) -> Option<String> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let Ok(Ok(client)) = timeout_at(deadline, self.health.get()).await else { return None };
        let readable = "SELECT EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = 'drizzle' AND c.relname = '__migrated' AND has_schema_privilege(n.oid, 'USAGE') AND has_table_privilege(c.oid, 'SELECT'))";
        let Ok(Ok(found)) = timeout_at(deadline, client.query_one(readable, &[])).await else { return None };
        if !found.try_get::<_, bool>(0).unwrap_or(false) {
            return None;
        }
        let Ok(Ok(rows)) = timeout_at(deadline, client.query("SELECT fingerprint FROM drizzle.__migrated", &[])).await else { return None };
        rows.first().and_then(|row| row.try_get::<_, String>(0).ok())
    }

    pub async fn borrow(pool: &Pool) -> Result<Db, DbError> {
        let db = Db::new(pool.get().await?);
        if crate::outside::rehearsing() {
            db.begin("BEGIN READ ONLY").await?;
        }
        Ok(db)
    }

    pub async fn with_tenant<T, F, Fut>(&self, tenant: &TenantContext, options: &TxOptions, work: F) -> Result<T, Error>
    where
        F: FnOnce(Db) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        Self::tenant_on(&self.app, tenant, options, work).await
    }

    pub async fn with_side_tenant<T, F, Fut>(&self, tenant: &TenantContext, work: F) -> Result<T, Error>
    where
        F: FnOnce(Db) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        Self::tenant_on(&self.side, tenant, &TxOptions::default(), work).await
    }

    pub async fn tenant_on<T, F, Fut>(pool: &Pool, tenant: &TenantContext, options: &TxOptions, work: F) -> Result<T, Error>
    where
        F: FnOnce(Db) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        check_context(tenant)?;
        let db = Self::borrow(pool).await?;
        if let Err(error) = db.begin(if options.snapshot { "BEGIN ISOLATION LEVEL REPEATABLE READ" } else { "BEGIN" }).await {
            db.give_back(true).await;
            return Err(error.into());
        }
        let entered = enter(&db, tenant, options.request_host.as_deref()).await;
        let out = match entered {
            #[cfg(feature = "harness")]
            Ok(()) => crate::harness::TENANT.scope(tenant.clone(), work(db.clone())).await,
            #[cfg(not(feature = "harness"))]
            Ok(()) => work(db.clone()).await,
            Err(error) => Err(error.into()),
        };
        finish(db, out).await
    }

    pub async fn system<T, F, Fut>(&self, work: F) -> Result<T, Error>
    where
        F: FnOnce(Db) -> Fut,
        Fut: Future<Output = Result<T, Error>>,
    {
        let db = Self::borrow(&self.migrator).await?;
        if let Err(error) = db.begin("BEGIN").await {
            db.give_back(true).await;
            return Err(error.into());
        }
        let out = work(db.clone()).await;
        finish(db, out).await
    }
}

pub async fn finish<T>(db: Db, out: Result<T, Error>) -> Result<T, Error> {
    match out {
        Ok(value) => match db.batch("COMMIT").await {
            Ok(()) => {
                db.give_back(false).await;
                Ok(value)
            }
            Err(error) => {
                db.give_back(true).await;
                Err(error.into())
            }
        },
        Err(error) => {
            let broken = db.batch("ROLLBACK").await.is_err();
            db.give_back(broken).await;
            Err(error)
        }
    }
}

pub async fn database_now(db: &Db) -> Result<i64, DbError> {
    let row = db.query_opt("SELECT now() AS now", &[]).await?;
    row.and_then(|r| r.ms("now")).ok_or_else(|| DbError::new("the database gave no time"))
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::json::JsonObject;
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson, ToolError};
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::record::state::{AfterProvider, RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{Place, not_found, row_snapshot, table_relation, without_secrets};
use madops_base::tool::{ActionClass, RoleAction, SensitiveKind};
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};

pub type Row = JsonObject;

pub enum Remove {
    Trash,
    Values(&'static str),
}

pub struct Sends {
    pub going: fn(&Row) -> bool,
    pub carries: &'static [&'static str],
    pub ask: fn(&Row) -> (SensitiveKind, String),
}

pub struct ObjectKind {
    pub kind: &'static str,
    pub table: &'static str,
    pub columns: &'static [&'static str],
    pub remove: Remove,
    pub right: Option<(&'static str, RoleAction)>,
    pub stamped: bool,
    pub json_arrays: &'static [&'static str],
    pub saved: Option<fn(&Row) -> BusinessEventInput>,
    pub sends: Option<Sends>,
}

impl ObjectKind {
    pub const fn new(kind: &'static str, table: &'static str, columns: &'static [&'static str], remove: Remove) -> Self {
        Self { kind, table, columns, remove, right: None, stamped: false, json_arrays: &[], saved: None, sends: None }
    }
}

pub fn row_of(row: &madops_base::db::Row) -> Row {
    match row.to_json() {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

pub fn rows_of(found: &[madops_base::db::Row]) -> Vec<Row> {
    found.iter().map(row_of).collect()
}

pub fn id_of(row: &Row) -> String {
    text(row.get("id").unwrap_or(&Value::Null))
}

pub fn version_of(row: &Row) -> i64 {
    number(row.get("version").unwrap_or(&Value::Null)) as i64
}

pub fn number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => madops_base::z::string_to_number(s),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Null => 0.0,
        _ => f64::NAN,
    }
}

pub fn field<'a>(row: &'a Row, column: &str) -> &'a Value {
    row.get(column).unwrap_or(&Value::Null)
}

pub fn snapshot_of(row: &Row, kind: &ObjectKind) -> JsonObject {
    let mut state = Map::new();
    for column in kind.columns {
        if let Some(value) = row.get(*column) {
            state.insert((*column).to_owned(), value.clone());
        }
    }
    row_snapshot(&table_relation(kind.table), &state)
}

fn place_params(place: &Place, id: &str) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id)]
}

pub async fn load_row(db: &Db, place: &Place, kind: &ObjectKind, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let sql = format!("SELECT * FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", kind.table, if lock { "FOR UPDATE" } else { "" });
    Ok(db.query(&sql, &place_params(place, id)).await?.first().map(row_of))
}

pub async fn must_load(db: &Db, place: &Place, kind: &ObjectKind, id: &str, lock: bool) -> Result<Row, Error> {
    load_row(db, place, kind, id, lock).await?.ok_or_else(|| not_found().into())
}

pub fn log_change(ctx: &Ctx, kind: &ObjectKind, before: Option<&Row>, after: &Row) {
    ctx.activity.change(ChangeLine::new(
        kind.kind,
        id_of(after),
        before.map(|b| snapshot_of(b, kind)),
        Some(snapshot_of(after, kind)),
        before.map(version_of),
        version_of(after),
    ));
    if let Some(saved) = kind.saved {
        ctx.activity.event(saved(after));
    }
}

fn encode(value: &Value, json_array: bool) -> Param {
    match value {
        Value::Array(_) if json_array => Param::json(value),
        Value::Object(_) => Param::json(value),
        other => Param::from_value(other),
    }
}

pub async fn insert_row(db: &Db, place: &Place, kind: &ObjectKind, values: &Row) -> Result<Row, Error> {
    let columns: Vec<&String> = values.keys().collect();
    let mut names = vec!["\"sub_account_id\"".to_owned(), "\"account_id\"".to_owned()];
    names.extend(columns.iter().map(|c| format!("\"{c}\"")));
    let mut params = vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())];
    params.extend(columns.iter().map(|c| encode(&values[c.as_str()], kind.json_arrays.contains(&c.as_str()))));
    let holes: Vec<String> = (1..=params.len()).map(|i| format!("${i}")).collect();
    let sql = format!("INSERT INTO {} ({}) VALUES ({}) RETURNING *", kind.table, names.join(", "), holes.join(", "));
    db.query(&sql, &params).await?.first().map(row_of).ok_or_else(|| Error::other(format!("a new {} came back empty", kind.kind)))
}

pub async fn insert_unless_default<F>(db: &Db, place: &Place, kind: &ObjectKind, values: &Row, read: F) -> Result<Option<Row>, Error>
where
    F: Fn(Option<&Row>) -> Value,
{
    db.execute("SAVEPOINT first_save", &[]).await?;
    let made = insert_row(db, place, kind, values).await?;
    let same = madops_base::json::same_value(&read(None), &read(Some(&made)));
    db.execute(if same { "ROLLBACK TO SAVEPOINT first_save" } else { "RELEASE SAVEPOINT first_save" }, &[]).await?;
    Ok(if same { None } else { Some(made) })
}

pub async fn update_row(db: &Db, place: &Place, kind: &ObjectKind, id: &str, values: &Row) -> Result<Row, Error> {
    let columns: Vec<&String> = values.keys().collect();
    let mut sets: Vec<String> = columns.iter().enumerate().map(|(i, c)| format!("\"{c}\" = ${}", i + 4)).collect();
    sets.push("version = version + 1".to_owned());
    let touched = if kind.stamped && !values.contains_key("updated_at") { ", updated_at = now()" } else { "" };
    let sql = format!("UPDATE {} SET {}{} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *", kind.table, sets.join(", "), touched);
    let mut params = place_params(place, id);
    params.extend(columns.iter().map(|c| encode(&values[c.as_str()], kind.json_arrays.contains(&c.as_str()))));
    db.query(&sql, &params).await?.first().map(row_of).ok_or_else(|| not_found().into())
}

pub struct NeedsReconnect {
    pub reason: String,
    pub action: String,
    pub why: Box<dyn Fn(&Row) -> String + Send + Sync>,
    pub events: Box<dyn Fn(&Row) -> Vec<BusinessEventInput> + Send + Sync>,
}

pub fn keep_needs_reconnect(ctx: &Ctx, place: &Place, kind: &'static ObjectKind, asked: &Row, mark: NeedsReconnect) {
    let Some(token) = asked.get("token_secret_id").and_then(Value::as_str).map(str::to_owned) else { return };
    if asked.get("status").and_then(Value::as_str) != Some("connected") {
        return;
    }
    let tenant = ctx.tenant.clone();
    let place = place.clone();
    let id = id_of(asked);
    ctx.keep(Box::new(move |db: Db| {
        Box::pin(async move {
            let sql = format!("SELECT * FROM {} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'connected' AND token_secret_id = $4 FOR UPDATE", kind.table);
            let mut params = place_params(&place, &id);
            params.push(Param::from(token.as_str()));
            let Some(before) = db.query(&sql, &params).await?.first().map(row_of) else { return Ok(()) };
            let mut values = Map::new();
            values.insert("status".into(), json!("needs-reconnect"));
            values.insert("status_reason".into(), json!(mark.reason));
            let after = update_row(&db, &place, kind, &id_of(&before), &values).await?;
            let line = ChangeLine::new(kind.kind, id_of(&after), Some(snapshot_of(&before, kind)), Some(snapshot_of(&after, kind)), Some(version_of(&before)), version_of(&after));
            append_action(
                &db,
                &tenant,
                &ActionInput {
                    action: mark.action.clone(),
                    action_class: Some(ActionClass::Irreversible),
                    lines: vec![line],
                    events: (mark.events)(&after),
                    reason: Some((mark.why)(&after)),
                    entry_id: None,
                    undo_of: None,
                    needs: Vec::new(),
                },
                &AppendOptions { tenant_entered: true, continues: None },
            )
            .await?;
            Ok(())
        })
    }));
}

pub async fn change_row(ctx: &Ctx, db: &Db, place: &Place, kind: &ObjectKind, before: &Row, values: &Row, observed: bool) -> Result<(Row, bool), Error> {
    let differs = values.iter().any(|(column, value)| !same_stored(field(before, column), value));
    if !differs {
        return Ok((before.clone(), false));
    }
    if !observed {
        ask_before_sending(ctx, kind, before, values)?;
    }
    let after = update_row(db, place, kind, &id_of(before), values).await?;
    log_change(ctx, kind, Some(before), &after);
    Ok((after, true))
}

pub async fn reconnect_row(ctx: &Ctx, db: &Db, place: &Place, kind: &ObjectKind, existing: &Row, secret_id: &str, values: &Row) -> Result<Row, Error> {
    let old = existing.get("token_secret_id").and_then(Value::as_str).map(str::to_owned);
    let sql = format!("UPDATE {} SET token_secret_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING *", kind.table);
    let mut params = place_params(place, &id_of(existing));
    params.push(Param::from(secret_id));
    let tokened = db.query(&sql, &params).await?.first().map(row_of).ok_or_else(|| Error::from(not_found()))?;
    let (row, _) = change_row(ctx, db, place, kind, &tokened, values, false).await?;
    if let Some(old) = old
        && old != secret_id
    {
        madops_base::secrets::secrets::delete(db, &old).await?;
    }
    Ok(row)
}

pub fn ask_before_sending(ctx: &Ctx, kind: &ObjectKind, before: &Row, values: &Row) -> Result<(), Error> {
    if let Some((sensitive, words)) = sending_ask(ctx, kind, before, values)? {
        return Err(Error::NeedsPerson(NeedsPerson { kind: sensitive, message: words, count: None, cost: None, later: false }));
    }
    Ok(())
}

pub fn sending_ask(ctx: &Ctx, kind: &ObjectKind, before: &Row, values: &Row) -> Result<Option<(SensitiveKind, String)>, Error> {
    let Some(sends) = &kind.sends else {
        if kind.columns.contains(&"scheduled_by") {
            return Err(Error::other(format!("{} keeps who it sends for (scheduled_by) but does not say how it sends (ObjectKind.sends)", kind.kind)));
        }
        return Ok(None);
    };
    if ctx.approved || !ctx.not_by_a_person() {
        return Ok(None);
    }
    let mut after = before.clone();
    for (column, value) in values {
        after.insert(column.clone(), value.clone());
    }
    if !(sends.going)(&after) {
        return Ok(None);
    }
    let starts = !(sends.going)(before);
    let carries = values.iter().any(|(column, value)| sends.carries.contains(&column.as_str()) && !same_stored(field(before, column), value));
    if !starts && !carries {
        return Ok(None);
    }
    Ok(Some((sends.ask)(&after)))
}

fn iso_like(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 11 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[5..7].iter().all(u8::is_ascii_digit) && b[7] == b'-' && b[8..10].iter().all(u8::is_ascii_digit) && b[10] == b'T'
}

pub fn same_stored(stored: &Value, next: &Value) -> bool {
    if let (Value::String(a), Value::String(b)) = (stored, next)
        && iso_like(a)
        && iso_like(b)
    {
        let pa = madops_base::js::date_parse(a);
        let pb = madops_base::js::date_parse(b);
        return match (pa, pb) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        };
    }
    madops_base::json::canonical_json(stored) == madops_base::json::canonical_json(next)
}

pub async fn restore_row(db: &Db, place: &Place, kind: &ObjectKind, id: &str, state: &Value) -> Result<i64, Error> {
    let Value::Object(state) = state else {
        return match kind.remove {
            Remove::Trash => {
                let sql = format!(
                    "UPDATE {} SET deleted_at = coalesce(deleted_at, now()), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                    kind.table
                );
                let row = db.query(&sql, &place_params(place, id)).await?.first().map(row_of).ok_or_else(|| Error::from(not_found()))?;
                Ok(number(field(&row, "version")) as i64)
            }
            Remove::Values(values) => {
                let values: Value = serde_json::from_str(values).map_err(|e| Error::other(e.to_string()))?;
                Box::pin(restore_row(db, place, kind, id, &values)).await
            }
        };
    };
    let kept = without_secrets(state);
    let columns: Vec<&&str> = kind.columns.iter().filter(|c| kept.contains_key(**c)).collect();
    if columns.is_empty() {
        return Err(Error::other(format!("a {} snapshot holds none of its columns", kind.kind)));
    }
    let list = columns.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    let picked = columns.iter().map(|c| format!("r.\"{c}\"")).collect::<Vec<_>>().join(", ");
    let sql = format!(
        "UPDATE {table} t SET ({list}) = (SELECT {picked} FROM jsonb_populate_record(NULL::{table}, $4::jsonb) r),
       version = t.version + 1
     WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = $3 RETURNING t.version",
        table = kind.table
    );
    let mut params = place_params(place, id);
    params.push(Param::Text(madops_base::json::stringify(&Value::Object(kept))));
    let row = db.query(&sql, &params).await?.first().map(row_of).ok_or_else(|| Error::from(not_found()))?;
    Ok(number(field(&row, "version")) as i64)
}

#[async_trait]
pub trait UndoHooks: Send + Sync {
    async fn check(&self, _db: &Db, _place: &Place, _id: &str, _state: &Value) -> Result<(), Error> {
        Ok(())
    }
    async fn after(&self, _db: &Db, _place: &Place, _was: Option<&Row>, _now: Option<&Row>, _state: &Value) -> Result<(), Error> {
        Ok(())
    }
    async fn may_undo(&self, _ctx: &Ctx, _place: &Place, _id: &str) -> Result<(), Error> {
        Ok(())
    }
    async fn provider(&self, _db: &Db, _place: &Place, _id: &str, _state: &Value, _ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        Ok(None)
    }

    fn has_provider(&self) -> bool {
        false
    }
}

pub struct NoHooks;

impl UndoHooks for NoHooks {}

pub struct ObjectUndo {
    pub kind: &'static ObjectKind,
    pub hooks: Arc<dyn UndoHooks>,
}

pub fn undo_target(kind: &'static ObjectKind) -> ObjectUndo {
    ObjectUndo { kind, hooks: Arc::new(NoHooks) }
}

pub fn undo_target_with(kind: &'static ObjectKind, hooks: Arc<dyn UndoHooks>) -> ObjectUndo {
    ObjectUndo { kind, hooks }
}

impl ObjectUndo {
    pub async fn restore_plain(&self, db: &Db, place: &Place, id: &str, state: &Value) -> Result<Restored, Error> {
        self.hooks.check(db, place, id, state).await?;
        let was = load_row(db, place, self.kind, id, false).await?;
        let version = restore_row(db, place, self.kind, id, state).await?;
        let now = load_row(db, place, self.kind, id, false).await?;
        self.hooks.after(db, place, was.as_ref(), now.as_ref(), state).await?;
        Ok(Restored { version, also_changed: None, put: None })
    }

    pub async fn describe_plain(&self, db: &Db, place: &Place, id: &str) -> Result<Option<String>, Error> {
        let row = load_row(db, place, self.kind, id, false).await?;
        let name = row.as_ref().and_then(|r| {
            for key in ["name", "title", "author"] {
                match r.get(key) {
                    None | Some(Value::Null) => continue,
                    Some(v) => return Some(v.clone()),
                }
            }
            None
        });
        Ok(Some(match name {
            Some(Value::String(s)) if !s.is_empty() => format!("it is now \"{s}\""),
            _ => String::new(),
        }))
    }

    pub async fn after_undo_plain(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let Some(saved) = self.kind.saved else { return Ok(()) };
        let db = madops_base::record::db_of(ctx)?;
        for item in items {
            if let Some(row) = load_row(db, place, self.kind, &item.record_id, false).await? {
                ctx.activity.event(saved(&row));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl RecordUndoTarget for ObjectUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_row(db, place, self.kind, record_id, true).await?.map(|r| version_of(&r)))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.restore_plain(db, place, record_id, state).await
    }

    async fn provider(&self, db: &Db, place: &Place, record_id: &str, state: &Value, ctx: Option<&Ctx>) -> Result<Option<AfterProvider>, Error> {
        self.hooks.provider(db, place, record_id, state, ctx).await
    }

    fn has_provider(&self) -> bool {
        self.hooks.has_provider()
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        self.describe_plain(db, place, record_id).await
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        self.kind.right.map(|(module, action)| (module.to_owned(), action))
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, record_id: &str) -> Result<(), Error> {
        self.hooks.may_undo(ctx, place, record_id).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        self.after_undo_plain(ctx, place, items).await
    }
}

pub fn principal_of(ctx: &Ctx) -> String {
    format!("{}:{}", ctx.tenant.principal.kind.as_str(), ctx.tenant.principal.id)
}

pub fn iso_or_null(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(madops_base::js::date_parse(s).map_or_else(|| s.clone(), madops_base::json::iso_ms)),
        Value::Number(n) => n.as_f64().map(|ms| madops_base::json::iso_ms(ms as i64)),
        _ => None,
    }
}

pub fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => madops_base::json::js_number(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

pub fn obj(pairs: Vec<(&str, Value)>) -> Row {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

pub fn tool_error(code: &str, message: impl Into<String>) -> ToolError {
    let code = match code {
        "invalid_input" => madops_base::error::ErrorCode::InvalidInput,
        "forbidden" => madops_base::error::ErrorCode::Forbidden,
        "approval_required" => madops_base::error::ErrorCode::ApprovalRequired,
        "closed_to_surface" => madops_base::error::ErrorCode::ClosedToSurface,
        "not_found" => madops_base::error::ErrorCode::NotFound,
        "operation_conflict" => madops_base::error::ErrorCode::OperationConflict,
        "operation_in_progress" => madops_base::error::ErrorCode::OperationInProgress,
        "quota_exceeded" => madops_base::error::ErrorCode::QuotaExceeded,
        "unauthenticated" => madops_base::error::ErrorCode::Unauthenticated,
        _ => madops_base::error::ErrorCode::Internal,
    };
    ToolError::new(code, message)
}

pub fn js_trim(text: &str) -> String {
    madops_base::z::js_trim(text).to_owned()
}

pub fn js_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

pub fn js_collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

pub fn js_replace_all(pattern: &regex::Regex, haystack: &str, replacement: &str) -> String {
    pattern
        .replace_all(haystack, |caps: &regex::Captures<'_>| {
            let whole = caps.get(0).map_or(0..0, |m| m.range());
            let mut out = String::new();
            let mut rest = replacement;
            while let Some(at) = rest.find('$') {
                out.push_str(&rest[..at]);
                let after = &rest[at + 1..];
                match after.chars().next() {
                    Some('$') => out.push('$'),
                    Some('&') => out.push_str(&haystack[whole.clone()]),
                    Some('`') => out.push_str(&haystack[..whole.start]),
                    Some('\'') => out.push_str(&haystack[whole.end..]),
                    _ => {
                        out.push('$');
                        rest = after;
                        continue;
                    }
                }
                rest = &after[1..];
            }
            out.push_str(rest);
            out
        })
        .into_owned()
}

pub fn sha256_hex(value: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(value.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn js_number_value(n: f64) -> Value {
    madops_base::z::number_value(n)
}

pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn js_slice(text: &str, start: usize, end: Option<usize>) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = end.unwrap_or(units.len()).min(units.len());
    let start = start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

pub fn to_fixed(value: f64, digits: usize) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return madops_base::json::js_number(value);
    }
    let wide = format!("{:.*}", digits + 25, value.abs());
    let (whole, fraction) = wide.split_once('.').unwrap_or((wide.as_str(), ""));
    let mut kept: Vec<u8> = whole.bytes().chain(fraction.bytes().take(digits)).collect();
    if fraction.as_bytes().get(digits).is_some_and(|d| *d >= b'5') {
        let mut i = kept.len();
        loop {
            if i == 0 {
                kept.insert(0, b'1');
                break;
            }
            i -= 1;
            if kept[i] == b'9' {
                kept[i] = b'0';
            } else {
                kept[i] += 1;
                break;
            }
        }
    }
    let split = kept.len() - digits;
    let mut out = String::from_utf8(kept[..split].to_vec()).unwrap_or_default();
    if digits > 0 {
        out.push('.');
        out.push_str(std::str::from_utf8(&kept[split..]).unwrap_or_default());
    }
    if value < 0.0 {
        out.insert(0, '-');
    }
    out
}

pub fn opt_str(row: &Row, column: &str) -> Value {
    match row.get(column) {
        Some(Value::String(s)) => Value::String(s.clone()),
        _ => Value::Null,
    }
}

pub fn str_list(value: &Value) -> Vec<String> {
    value.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

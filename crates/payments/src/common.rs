// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use base64::Engine;
use madops_base::context::{CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::JsonObject;
use madops_base::params;
use madops_base::record::{Place, RecordUndoTarget, Restored, Taken, VisibleOptions, find_records, row_snapshot, standard_values, take_again, take_records, visible_record, without_secrets};
use madops_base::seams::engine::take_due;
use madops_base::seams::payment_providers::{PaymentMethodKind, PaymentProvider};
use madops_base::tenant::{PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, GuidePrice, Permission, RoleAction, Tool, UndoRule};
use serde_json::{Map, Value, json};

use crate::deps::Deps;
use crate::util::{get, ids, num, opt, s};

pub const MODULE: &str = "payments";

pub fn staff() -> Vec<PrincipalKind> {
    madops_base::record::PRINCIPALS.to_vec()
}

pub fn staff_and_visitors() -> Vec<PrincipalKind> {
    let mut all = staff();
    all.push(PrincipalKind::Visitor);
    all
}

pub async fn page_expiry(db: &Db) -> Result<Value, Error> {
    let rows = db.query("SELECT payments.page_expiry() AS at", params![]).await?;
    rows.first().map(|r| r.value("at")).filter(|v| !v.is_null()).ok_or_else(|| Error::other("the database gave no time"))
}

pub fn not_copied() -> CopyRule {
    CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Money moved and documents issued belong to one Sub-account and are never copied.") }
}

pub fn catalogue_copy() -> CopyRule {
    CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("Snapshots copy the catalogue and settings; Shared items do not link them.") }
}

pub struct PageLinks {
    pub origin: String,
}

impl PageLinks {
    fn link(&self, path: String) -> String {
        madops_base::attention::app_link(&self.origin, &path).unwrap_or_else(|_| madops_base::urls::url_join(&self.origin, &path).unwrap_or(path))
    }
    pub fn invoice(&self, t: &str) -> String {
        self.link(format!("/invoices/{t}"))
    }
    pub fn estimate(&self, t: &str) -> String {
        self.link(format!("/estimates/{t}"))
    }
    pub fn payment_link(&self, t: &str) -> String {
        self.link(format!("/links/{t}"))
    }
    pub fn card(&self, t: &str) -> String {
        self.link(format!("/cards/{t}"))
    }
    pub fn document(&self, t: &str) -> String {
        self.link(format!("/documents/{t}"))
    }
    pub fn checkout(&self, id: &str) -> String {
        self.link(format!("/checkouts/{id}"))
    }
}

pub async fn page_links(deps: &Deps, place: &Place) -> Result<PageLinks, Error> {
    let host = deps.link_host();
    let link_place = madops_base::shared::links::LinkPlace { account_id: place.account_id.clone(), sub_account_id: Some(place.sub_account_id.clone()), brand_id: None };
    let origin = madops_base::shared::links::link_origin(host.as_deref(), &link_place, &deps.pay_origin).await;
    Ok(PageLinks { origin })
}

pub fn payer_answer(ctx: &Ctx, answer: Value) -> Value {
    if ctx.tenant.principal.kind != PrincipalKind::Visitor || !ctx.via.is_empty() {
        return answer;
    }
    let Value::Object(mut out) = answer else { return answer };
    if out.contains_key("contactId") {
        out.insert("contactId".into(), Value::Null);
    }
    for part in ["checkout", "order", "payment"] {
        if let Some(Value::Object(inner)) = out.get_mut(part) {
            if inner.contains_key("contactId") {
                inner.insert("contactId".into(), Value::Null);
            }
        }
    }
    Value::Object(out)
}

pub fn to_payer(mut tool: Tool) -> Tool {
    let inner = tool.handler.clone();
    tool.handler = Arc::new(move |input: Value, ctx: Ctx| {
        let inner = inner.clone();
        Box::pin(async move {
            let asked = ctx.clone();
            let out = inner(input, ctx).await?;
            Ok(payer_answer(&asked, out))
        })
    });
    tool
}

pub fn perm(action: RoleAction) -> Permission {
    Permission { module: MODULE, action }
}

pub fn pay_tool(action: RoleAction, mut tool: Tool) -> Tool {
    if tool.undo == UndoRule::none("Reads change nothing.") {
        tool.undo = match tool.action_class {
            ActionClass::Reversible => UndoRule::by(madops_base::record::UNDO_TOOL),
            ActionClass::Read => UndoRule::none("Reads change nothing."),
            ActionClass::Compensatable => UndoRule::none("Money that moved is corrected by a new action, such as a refund or a void."),
            ActionClass::Irreversible => UndoRule::none("What was sent, signed or disclosed cannot be taken back."),
        };
    }
    if tool.principals.is_empty() {
        tool.principals = staff();
    }
    if tool.copy.reason == Some("") {
        tool.copy = not_copied();
    }
    tool.permission = perm(action);
    tool
}

pub fn db_of(ctx: &Ctx) -> Result<&Db, Error> {
    ctx.db.as_ref().ok_or_else(|| Error::other("Payments tools run on the database; give the runtime one."))
}

pub fn place_of(ctx: &Ctx) -> Result<Place, ToolError> {
    match &ctx.tenant.sub_account_id {
        Some(sub) => Ok(Place::new(sub.clone(), ctx.tenant.account_id.clone())),
        None => Err(ToolError::new(ErrorCode::InvalidInput, "Payments of a Sub-account run in that Sub-account; choose one.")),
    }
}

pub fn invalid(path: impl Into<String>, message: impl Into<String>) -> ToolError {
    madops_base::record::invalid(path, message)
}

pub fn not_found() -> ToolError {
    madops_base::record::not_found()
}

pub fn tool_error(code: ErrorCode, message: impl Into<String>) -> ToolError {
    ToolError::new(code, message)
}

pub fn today(now: i64) -> String {
    crate::util::day_of_ms(now)
}

pub fn token() -> String {
    let mut bytes = [0u8; 24];
    rand::fill(&mut bytes[..]);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn each_once(channels: &[String]) -> Vec<String> {
    crate::util::unique(channels.iter().cloned())
}

pub const KIND_TABLES: [(&str, &str); 29] = [
    ("payment-account", "accounts"),
    ("payment-settings", "settings"),
    ("product", "products"),
    ("price", "prices"),
    ("variant", "variants"),
    ("tax-rate", "tax_rates"),
    ("coupon", "coupons"),
    ("shipping-rate", "shipping_rates"),
    ("invoice", "invoices"),
    ("payment", "payments"),
    ("refund", "refunds"),
    ("saved-card", "cards"),
    ("card-link", "card_links"),
    ("gift-card", "gift_cards"),
    ("payment-link", "links"),
    ("cart", "carts"),
    ("checkout", "checkouts"),
    ("order", "orders"),
    ("subscription", "subscriptions"),
    ("invoice-schedule", "schedules"),
    ("estimate", "estimates"),
    ("payment-export", "exports"),
    ("account-sale", "account_sales"),
    ("document-template", "document_templates"),
    ("invoice-template", "invoice_templates"),
    ("document", "documents"),
    ("document-recipient", "document_recipients"),
    ("product-review", "product_reviews"),
    ("order-review-link", "order_review_links"),
];

pub fn table_of(kind: &str) -> &'static str {
    KIND_TABLES.iter().find(|(k, _)| *k == kind).map(|(_, t)| *t).unwrap_or("undefined")
}

#[derive(Clone, Debug)]
pub struct Snap {
    pub value: JsonObject,
    pub version: i64,
}

#[derive(Clone, Debug)]
pub struct RowPlace {
    pub sub_account_id: Option<String>,
    pub account_id: String,
}

impl From<&Place> for RowPlace {
    fn from(place: &Place) -> Self {
        Self { sub_account_id: Some(place.sub_account_id.clone()), account_id: place.account_id.clone() }
    }
}

impl RowPlace {
    pub fn new(sub_account_id: Option<String>, account_id: impl Into<String>) -> Self {
        Self { sub_account_id, account_id: account_id.into() }
    }
}

pub async fn snap(db: &Db, kind: &str, place: &RowPlace, id: &str, lock: bool) -> Result<Option<Snap>, Error> {
    let sql = format!(
        "SELECT to_jsonb(t) - 'version' AS value, t.version FROM payments.{} t
      WHERE t.sub_account_id IS NOT DISTINCT FROM $1::uuid AND t.account_id = $2 AND t.id = $3{}",
        table_of(kind),
        if lock { " FOR UPDATE" } else { "" }
    );
    let rows = db.query(&sql, params![opt(place.sub_account_id.clone()), place.account_id.as_str(), id]).await?;
    Ok(rows.first().map(|r| Snap { value: crate::util::object(r.value("value")), version: num(&r.value("version")) }))
}

fn line_state(kind: &str, value: &JsonObject) -> JsonObject {
    let Some(Value::Array(recipients)) = value.get("recipients") else { return value.clone() };
    if kind != "estimate" {
        return value.clone();
    }
    let mut out = value.clone();
    out.insert(
        "recipients".into(),
        Value::Array(
            recipients
                .iter()
                .map(|r| match r {
                    Value::Object(map) => Value::Object(map.iter().filter(|(k, _)| k.as_str() != "token").map(|(k, v)| (k.clone(), v.clone())).collect()),
                    other => other.clone(),
                })
                .collect(),
        ),
    );
    out
}

pub fn logged(ctx: &Ctx, kind: &str, id: &str, sub_account_id: Option<&str>, before: Option<&Snap>, after: &Snap) {
    let relation = format!("payments.{}", table_of(kind));
    let mut line = ChangeLine::new(
        kind,
        id,
        before.map(|b| row_snapshot(&relation, &line_state(kind, &b.value))),
        Some(row_snapshot(&relation, &line_state(kind, &after.value))),
        before.map(|b| b.version),
        after.version,
    );
    if let Some(sub) = sub_account_id {
        line.sub_account = LinePlace::SubAccount(sub.to_owned());
    }
    ctx.activity.change(line);
}

pub async fn log_row(ctx: &Ctx, kind: &str, place: &RowPlace, id: &str, before: Option<&Snap>) -> Result<Snap, Error> {
    let after = snap(db_of(ctx)?, kind, place, id, false).await?.ok_or_else(|| Error::other(format!("the {kind} {id} vanished during its change")))?;
    logged(ctx, kind, id, place.sub_account_id.as_deref(), before, &after);
    Ok(after)
}

pub async fn log_place(ctx: &Ctx, kind: &str, place: &Place, id: &str, before: Option<&Snap>) -> Result<Snap, Error> {
    log_row(ctx, kind, &RowPlace::from(place), id, before).await
}

pub async fn snap_place(db: &Db, kind: &str, place: &Place, id: &str) -> Result<Option<Snap>, Error> {
    snap(db, kind, &RowPlace::from(place), id, false).await
}

pub fn buyer_logged_as(snapshot: Value, hidden: &std::collections::BTreeSet<String>) -> Value {
    let gone: Vec<&str> = ["email", "phone", "address"].into_iter().filter(|k| hidden.contains(*k)).collect();
    let Value::Object(map) = snapshot else { return snapshot };
    if gone.is_empty() {
        return Value::Object(map);
    }
    let without = |value: &Map<String, Value>| -> Map<String, Value> { value.iter().filter(|(k, _)| !gone.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect() };
    let mut row = without(&map);
    if let Some(Value::Object(customer)) = row.get("customer") {
        let c = without(customer);
        row.insert("customer".into(), Value::Object(c));
    }
    Value::Object(row)
}

static COLUMNS: LazyLock<Mutex<HashMap<String, Vec<String>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn not_restored(table: &str) -> &'static [&'static str] {
    match table {
        "invoices" => &["last_viewed_event_at"],
        "estimates" => &["viewed_events"],
        "subscriptions" => &["created_told_at"],
        _ => &[],
    }
}

async fn restorable(db: &Db, table: &str) -> Result<Vec<String>, Error> {
    if let Some(found) = COLUMNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(table) {
        return Ok(found.clone());
    }
    let rows = db
        .query(
            "SELECT a.attname AS column_name FROM pg_catalog.pg_attribute a
        WHERE a.attrelid = format('payments.%I', $1::text)::regclass AND a.attnum > 0 AND NOT a.attisdropped AND has_column_privilege(a.attrelid, a.attnum, 'UPDATE')
        ORDER BY a.attnum",
            params![table],
        )
        .await?;
    let list: Vec<String> = rows
        .iter()
        .map(|r| r.string("column_name"))
        .filter(|c| !["sub_account_id", "account_id", "id", "version"].contains(&c.as_str()) && !not_restored(table).contains(&c.as_str()))
        .collect();
    COLUMNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(table.to_owned(), list.clone());
    Ok(list)
}

pub struct RowUndo {
    pub kind: &'static str,
}

impl RowUndo {
    pub async fn lock_version_of(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let sql = format!("SELECT version FROM payments.{} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", table_of(self.kind));
        let rows = db.query(&sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?;
        Ok(rows.first().map(|r| num(&r.value("version"))))
    }

    pub async fn restore_row(&self, db: &Db, place: &Place, id: &str, state: &Value) -> Result<Restored, Error> {
        let kind = self.kind;
        let table = table_of(kind);
        let numbered = matches!(kind, "invoice" | "estimate" | "order");
        if state.is_null() {
            let rows = db
                .query(
                    &format!("UPDATE payments.{table} SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version"),
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
                )
                .await?;
            if numbered {
                give_number_back(db, place, kind, table, id).await?;
            }
            return Ok(Restored { version: rows.first().map_or(0, |r| num(&r.value("version"))), ..Restored::default() });
        }
        let mut state = state.clone();
        if numbered {
            if let Value::Object(map) = &state {
                state = Value::Object(take_number_again(db, place, kind, table, id, map.clone()).await?);
            }
        }
        let values = match &state {
            Value::Object(map) => without_secrets(map),
            _ => Map::new(),
        };
        let columns: Vec<String> = restorable(db, table).await?.into_iter().filter(|c| values.contains_key(c)).collect();
        let list = columns.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
        let rows = db
            .query(
                &format!(
                    "UPDATE payments.{table} t SET ({list}) = (SELECT {list} FROM jsonb_populate_record(NULL::payments.{table}, $4::jsonb)), version = t.version + 1
          WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = $3 RETURNING t.version"
                ),
                params![place.sub_account_id.as_str(), place.account_id.as_str(), id, Param::json(&Value::Object(values))],
            )
            .await?;
        Ok(Restored { version: rows.first().map_or(0, |r| num(&r.value("version"))), ..Restored::default() })
    }
}

#[async_trait]
impl RecordUndoTarget for RowUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.lock_version_of(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.restore_row(db, place, record_id, state).await
    }
}

pub fn row_undo_target(kind: &'static str) -> Arc<dyn RecordUndoTarget> {
    Arc::new(RowUndo { kind })
}

fn prefix_of(kind: &str) -> &'static str {
    match kind {
        "invoice" => "INV",
        "estimate" => "EST",
        _ => "ORD",
    }
}

pub async fn next_number(db: &Db, place: &Place, kind: &str, prefix: Option<&str>) -> Result<String, Error> {
    let rows = db
        .query(
            "INSERT INTO payments.sequences (sub_account_id, account_id, kind, last) VALUES ($1, $2, $3, 1)
     ON CONFLICT (sub_account_id, account_id, kind) DO UPDATE SET last = payments.sequences.last + 1 RETURNING last",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), kind],
        )
        .await?;
    let last = rows.first().map_or(1, |r| num(&r.value("last")));
    let prefix = prefix.map_or_else(|| format!("{}-", prefix_of(kind)), str::to_owned);
    Ok(format!("{prefix}{last:0>6}"))
}

pub const NUMBER_PREFIX: &str = "^[A-Za-z0-9 ._/#-]{0,19}[A-Za-z ._/#-]$";

pub fn number_digits(number: &str, kind: &str) -> Option<String> {
    if kind == "order" {
        let (head, digits) = number.split_once('-')?;
        if head.is_empty() || !head.bytes().all(|b| b.is_ascii_uppercase()) || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return Some(digits.to_owned());
    }
    if number.contains('~') {
        return None;
    }
    let end = number.len();
    let start = number.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    (start < end).then(|| number[start..].to_owned())
}

pub fn renumbered(number: &str, prefix: &str) -> String {
    match number_digits(number, "invoice") {
        None => number.to_owned(),
        Some(digits) => format!("{prefix}{digits}"),
    }
}

async fn give_number_back(db: &Db, place: &Place, kind: &str, table: &str, id: &str) -> Result<(), Error> {
    let made = db.query(&format!("SELECT number FROM payments.{table} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?;
    let digits = made.first().and_then(|r| r.str("number")).and_then(|n| number_digits(&n, kind));
    let Some(digits) = digits else { return Ok(()) };
    let taken: i64 = digits.parse::<f64>().map_or(0, |f| f as i64);
    let statement = if taken == 1 {
        "DELETE FROM payments.sequences WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND last = $4"
    } else {
        "UPDATE payments.sequences SET last = last - 1 WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND last = $4"
    };
    let given = db.execute(statement, params![place.sub_account_id.as_str(), place.account_id.as_str(), kind, taken]).await?;
    if given == 1 {
        db.query(
            &format!("UPDATE payments.{table} SET number = number || '~' || id WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
        )
        .await?;
    }
    Ok(())
}

async fn take_number_again(db: &Db, place: &Place, kind: &str, table: &str, id: &str, state: JsonObject) -> Result<JsonObject, Error> {
    let wanted = state.get("number").and_then(Value::as_str).map(str::to_owned);
    let Some(wanted) = wanted else { return Ok(state) };
    let Some(digits) = number_digits(&wanted, kind) else { return Ok(state) };
    let as_number: i64 = digits.parse::<f64>().map_or(0, |f| f as i64);
    db.query(
        "INSERT INTO payments.sequences (sub_account_id, account_id, kind, last) VALUES ($1, $2, $3, $4)
     ON CONFLICT (sub_account_id, account_id, kind) DO UPDATE SET last = greatest(payments.sequences.last, excluded.last)",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), kind, as_number],
    )
    .await?;
    let holder = db
        .query(
            &format!(
                "SELECT id FROM payments.{table} WHERE sub_account_id = $1 AND account_id = $2 AND id <> $3
        AND number ~ $4 AND substring(number from '([0-9]+)$')::numeric = $5::numeric LIMIT 1"
            ),
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id, if kind == "order" { "^[A-Z]+-[0-9]+$" } else { "^[^~]*[0-9]$" }, digits.as_str()],
        )
        .await?;
    if holder.is_empty() {
        return Ok(state);
    }
    let mut out = state;
    let prefix = &wanted[..wanted.len() - digits.len()];
    out.insert("number".into(), Value::String(next_number(db, place, kind, Some(prefix)).await?));
    Ok(out)
}

pub fn masked_gift_code(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let tail: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    format!("•••• {tail}")
}

pub fn default_settings() -> Value {
    json!({
        "id": null,
        "prices_include_tax": false,
        "automatic_tax": false,
        "reminder_days": [],
        "late_fee_micros": null,
        "late_fee_currency": null,
        "late_fee_after_days": null,
        "retry_days": [1, 3, 5],
        "retry_then_cancel": true,
        "methods": { "invoices": ["card"], "links": ["card"], "forms": ["card"] },
        "guest_checkout": true,
    })
}

pub async fn settings_of(db: &Db, place: &Place, lock: bool) -> Result<Value, Error> {
    let sql = format!("SELECT * FROM payments.settings WHERE sub_account_id = $1 AND account_id = $2{}", if lock { " FOR UPDATE" } else { "" });
    let rows = db.query(&sql, params![place.sub_account_id.as_str(), place.account_id.as_str()]).await?;
    Ok(rows.first().map_or_else(default_settings, |r| r.to_json()))
}

pub async fn account_of(db: &Db, tenant: &TenantContext, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    account_in(db, &tenant.account_id, tenant.sub_account_id.as_deref(), id, lock).await
}

pub async fn account_in(db: &Db, account_id: &str, sub_account_id: Option<&str>, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT * FROM payments.accounts WHERE account_id = $1 AND id = $2 AND sub_account_id IS NOT DISTINCT FROM $3 AND deleted_at IS NULL{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    let rows = db.query(&sql, params![account_id, id, opt(sub_account_id)]).await?;
    Ok(rows.first().map(|r| r.to_json()))
}

pub fn can_take_payments(account: &Value) -> bool {
    s(account, "status").as_deref() == Some("ready")
}

pub const NO_PAYMENT_ACCOUNT: &str = "This Sub-account has no ready Payment account, so it cannot ask anyone to pay: connect one in Payments first.";

pub fn payable_on(account: Option<Value>, path: &str, by_hand: Option<bool>) -> Result<Option<Value>, ToolError> {
    let Some(account) = account else {
        if by_hand == Some(true) {
            return Ok(None);
        }
        return Err(invalid(path, NO_PAYMENT_ACCOUNT));
    };
    if !can_take_payments(&account) {
        let why = if s(&account, "status").as_deref() == Some("disconnected") { "it was disconnected" } else { "the provider has not finished setting it up" };
        return Err(invalid(path, format!("That Payment account cannot take payments: {why}.")));
    }
    Ok(Some(account))
}

pub fn payable(account: Option<Value>, path: &str) -> Result<Value, ToolError> {
    payable_on(account, path, None).map(|a| a.unwrap_or(Value::Null))
}

pub async fn sales_account(db: &Db, place: &Place) -> Result<Option<Value>, Error> {
    let rows = db
        .query(
            "SELECT * FROM payments.accounts WHERE account_id = $1 AND sub_account_id = $2 AND status = 'ready' AND deleted_at IS NULL
        ORDER BY is_default DESC, created_at, id LIMIT 1",
            params![place.account_id.as_str(), place.sub_account_id.as_str()],
        )
        .await?;
    Ok(rows.first().map(|r| r.to_json()))
}

pub async fn provider_of(deps: &Deps, id: &str) -> Result<Arc<dyn PaymentProvider>, Error> {
    deps.provider(id).await?.ok_or_else(|| Error::other(format!("No payment provider {id} is plugged in.")))
}

pub fn provider_name(provider: &dyn PaymentProvider) -> String {
    let title = provider.title();
    title.split(" (").next().unwrap_or(title).trim().to_owned()
}

pub fn method_name(method: PaymentMethodKind) -> &'static str {
    match method {
        PaymentMethodKind::Card => "card",
        PaymentMethodKind::ApplePay => "apple-pay",
        PaymentMethodKind::GooglePay => "google-pay",
        PaymentMethodKind::BankDebit => "bank-debit",
        PaymentMethodKind::BankTransfer => "bank-transfer",
        PaymentMethodKind::PayLater => "pay-later",
    }
}

pub fn method_kind(name: &str) -> Option<PaymentMethodKind> {
    serde_json::from_value(json!(name)).ok()
}

pub async fn methods_of(deps: &Deps, account: Option<&Value>) -> Result<Vec<String>, Error> {
    let Some(account) = account else { return Ok(vec!["card".into()]) };
    Ok(match deps.provider(&crate::util::st(account, "provider")).await? {
        Some(p) => p.methods().iter().map(|m| method_name(*m).to_owned()).collect(),
        None => vec!["card".into()],
    })
}

#[derive(Clone, Debug)]
pub struct ContactInfo {
    pub id: String,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub city: Option<String>,
    pub name: String,
}

async fn contact_values(db: &Db, place: &Place, id: &str) -> Result<Option<ContactInfo>, Error> {
    let fields: Vec<String> = ["email", "phone", "city", "firstName", "lastName"].iter().map(|f| (*f).to_owned()).collect();
    let found = standard_values(db, place, "contact", &[id.to_owned()], &fields, false).await?;
    let Some(values) = found.get(id) else { return Ok(None) };
    let str_of = |k: &str| values.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned);
    let name = [str_of("firstName"), str_of("lastName")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    Ok(Some(ContactInfo { id: id.to_owned(), email: str_of("email"), phone: str_of("phone"), city: str_of("city"), name }))
}

pub async fn visible_contact(ctx: &Ctx, place: &Place, id: &str) -> Result<ContactInfo, Error> {
    let record = visible_record(ctx, place, id, VisibleOptions::default()).await?;
    if record.kind != "contact" {
        return Err(not_found().into());
    }
    contact_values(db_of(ctx)?, place, id).await?.ok_or_else(|| not_found().into())
}

pub async fn contact_info(db: &Db, place: &Place, id: Option<&str>) -> Result<Option<ContactInfo>, Error> {
    match id {
        None => Ok(None),
        Some(id) => contact_values(db, place, id).await,
    }
}

pub async fn held_addresses(db: &Db, place: &Place, id: &str, channel: &str) -> Result<Vec<String>, Error> {
    let key = if channel == "email" { "emails" } else { "phones" };
    let found = standard_values(db, place, "contact", &[id.to_owned()], &[key.to_owned()], false).await?;
    let items = found.get(id).and_then(|v| v.get(key)).and_then(Value::as_array);
    Ok(items.map(|items| items.iter().filter_map(|i| i.get("value").and_then(Value::as_str)).filter(|v| !v.is_empty()).map(str::to_owned).collect()).unwrap_or_default())
}

pub fn held<'a>(list: &'a [String], asked: &str, channel: &str) -> Option<&'a String> {
    let digits = |p: &str| p.chars().filter(char::is_ascii_digit).collect::<String>();
    let asked = asked.trim();
    list.iter().find(|v| if channel == "email" { v.trim().eq_ignore_ascii_case(asked) } else { !digits(asked).is_empty() && digits(v) == digits(asked) })
}

pub async fn chosen_address(ctx: &Ctx, place: &Place, contact_id: &str, channel: &str, asked: &str, path: &str) -> Result<String, Error> {
    let email = channel == "email";
    let what = if email { "email addresses" } else { "phone numbers" };
    let hidden = madops_base::shared::hidden_addresses(&ctx.visibility.hidden_fields);
    if (email && hidden.email) || (!email && hidden.phone) {
        return Err(invalid(path, format!("Your Role does not show Contacts' {what}: leave this out to send to their primary one.")).into());
    }
    let list = held_addresses(db_of(ctx)?, place, contact_id, channel).await?;
    held(&list, asked, channel).cloned().ok_or_else(|| invalid(path, format!("This is not one of this Contact's {what}.")).into())
}

pub async fn take_referenced(ctx: &Ctx, place: &Place, ids: &[Option<String>], changes: &[String]) -> Result<(), Error> {
    let all: Vec<String> = ids.iter().flatten().cloned().chain(changes.iter().cloned()).filter(|id| !id.is_empty()).collect();
    take_records(db_of(ctx)?, place, &all, changes).await
}

pub async fn records_named(db: &Db, place: &Place, kind: &str, row_ids: &[String]) -> Result<Vec<String>, Error> {
    if row_ids.is_empty() {
        return Ok(Vec::new());
    }
    let of = |table: &str, column: &str, by: &str| format!("SELECT t.{column}::text AS id FROM payments.{table} t WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.{by} = ANY ($3::uuid[])");
    let sql = match kind {
        "estimate" => "SELECT r.value->>'contactId' AS id FROM payments.estimates t CROSS JOIN LATERAL jsonb_array_elements(t.recipients) r
          WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.id = ANY ($3::uuid[])"
            .to_owned(),
        "document" => format!("{} UNION {}", of("document_recipients", "contact_id", "document_id"), of("documents", "record_id", "id")),
        "checkout" => format!("{} UNION {}", of("checkouts", "contact_id", "id"), of("orders", "contact_id", "checkout_id")),
        other => of(table_of(other), "contact_id", "id"),
    };
    let unique = crate::util::unique(row_ids.iter().cloned());
    let found = db.query(&sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), ids(&unique)]).await?;
    Ok(crate::util::unique(found.iter().filter_map(|r| r.str("id")).filter(|id| !id.is_empty())))
}

pub async fn lock_under<R, F, Fut>(ctx: &Ctx, place: &Place, kind: &str, row_ids: &[String], lock: F, also: &[Option<String>], changes: &[String]) -> Result<R, Error>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<R, Error>>,
{
    let db = db_of(ctx)?;
    let mut taken: Vec<Option<String>> = records_named(db, place, kind, row_ids).await?.into_iter().map(Some).collect();
    for a in also {
        if !taken.contains(a) {
            taken.push(a.clone());
        }
    }
    take_referenced(ctx, place, &taken, changes).await?;
    let locked = lock().await?;
    if records_named(db, place, kind, row_ids).await?.into_iter().any(|id| !taken.contains(&Some(id))) {
        return Err(gave_way().into());
    }
    Ok(locked)
}

pub struct Named {
    pub also: Vec<Option<String>>,
    pub changes: Vec<String>,
}

pub async fn retake_under<R, L, LF, N, NF>(ctx: &Ctx, place: &Place, kind: &str, row_ids: &[String], lock: L, named: N) -> Result<R, Error>
where
    L: Fn() -> LF,
    LF: Future<Output = Result<R, Error>>,
    N: Fn() -> NF,
    NF: Future<Output = Result<Named, Error>>,
{
    let db = db_of(ctx)?;
    take_again(
        db,
        GAVE_WAY,
        || async {
            let asked = named().await?;
            let mut taken: Vec<Option<String>> = records_named(db, place, kind, row_ids).await?.into_iter().map(Some).collect();
            for a in &asked.also {
                if !taken.contains(a) {
                    taken.push(a.clone());
                }
            }
            take_referenced(ctx, place, &taken, &asked.changes).await?;
            let locked = lock().await?;
            let again = named().await?;
            let moved = records_named(db, place, kind, row_ids).await?.into_iter().any(|id| !taken.contains(&Some(id)))
                || again.also.iter().any(|id| id.is_some() && !taken.contains(id))
                || again.changes.iter().any(|id| !asked.changes.contains(id));
            Ok(if moved { Taken::MovedSince } else { Taken::Done(locked) })
        },
        None,
    )
    .await
}

pub fn is_uuid(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 36 && b.iter().enumerate().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { *c == b'-' } else { c.is_ascii_hexdigit() })
}

pub async fn due_under<R, F, Fut>(ctx: &Ctx, place: &Place, event_id: &str, kind: &str, id: Option<&str>, lock: F) -> Result<(bool, Option<R>), Error>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<Option<R>, Error>>,
{
    let db = db_of(ctx)?;
    let row_id = id.filter(|i| is_uuid(i)).map(str::to_owned);
    let named: Vec<String> = match &row_id {
        None => Vec::new(),
        Some(r) => records_named(db, place, kind, std::slice::from_ref(r)).await?,
    };
    let as_opts: Vec<Option<String>> = named.iter().cloned().map(Some).collect();
    take_referenced(ctx, place, &as_opts, &[]).await?;
    if !take_due(db, event_id).await? {
        return Ok((false, None));
    }
    match row_id {
        None => Ok((true, None)),
        Some(r) => {
            let row = lock_under(ctx, place, kind, std::slice::from_ref(&r), || lock(r.clone()), &as_opts, &[]).await?;
            Ok((true, row))
        }
    }
}

pub fn gave_way() -> ToolError {
    let mut error = ToolError::new(ErrorCode::OperationInProgress, GAVE_WAY);
    error.retry_after_seconds = Some(1);
    error
}

pub const GAVE_WAY: &str = "This call met another changing the same things at once and gave way; nothing was changed. Send it again with the same operation id.";

pub async fn still_live(db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    Ok(find_records(db, place, &[id.to_owned()], false).await?.get(id).is_some_and(|r| r.deleted_at.is_none()))
}

pub const SEND_MESSAGE: &str = "conversations.send";
pub const SMS_ESTIMATE: &str = "phone.sms.estimate";

pub fn texts_estimate(price: Option<&GuidePrice>, texts: i64, description: &str) -> CostEstimate {
    let mut one = 10_000;
    if let Some(price) = price {
        if let Ok(p) = price("sms.out", 1.0) {
            one = p;
        }
    }
    CostEstimate {
        amount_micros: texts * one,
        currency: "USD".into(),
        description: if texts == 0 { description.to_owned() } else { format!("{description}, a US segment each: texts abroad cost more") },
    }
}

pub struct Text {
    pub contact_id: String,
    pub to: Option<String>,
    pub body: String,
}

pub async fn price_texts(ctx: &Ctx, texts: &[Text]) -> Result<(), Error> {
    let Some(estimate) = ctx.cost_estimate.clone() else { return Ok(()) };
    if !ctx.not_by_a_person() || texts.is_empty() {
        return Ok(());
    }
    let mut total = 0;
    let caller = ctx.tools();
    for text in texts {
        let ask = |body: String| {
            let mut input = json!({ "body": body, "contactId": text.contact_id });
            if let Some(to) = text.to.as_ref().filter(|t| !t.is_empty()) {
                input["to"] = json!(to);
            }
            caller.call_with(SMS_ESTIMATE, input, NestedCallOptions { our_prices: true, ..NestedCallOptions::default() })
        };
        let plain = ask(text.body.clone()).await?;
        let CallResult::Ok { data: said, .. } = plain else { continue };
        let footer = said.get("footer").and_then(Value::as_str).map(str::to_owned);
        let footed = match &footer {
            None => None,
            Some(f) => Some(ask(madops_base::shared::text_segments::with_footer(&text.body, Some(f))).await?),
        };
        let cost = match &footed {
            Some(CallResult::Ok { data, .. }) => data.get("cost").cloned().unwrap_or(Value::Null),
            _ => said.get("cost").cloned().unwrap_or(Value::Null),
        };
        if s(&cost, "currency").as_deref() == Some(estimate.currency.as_str()) {
            total += num(get(&cost, "amountMicros"));
        }
    }
    if total > estimate.amount_micros {
        return Err(Error::CostKnown(CostEstimate { amount_micros: total, currency: estimate.currency.clone(), description: format!("{}, at each text's country and length", estimate.description) }));
    }
    Ok(())
}

pub struct Message {
    pub contact_id: String,
    pub channel: String,
    pub to: Option<String>,
    pub subject: String,
    pub body: String,
    pub key: Option<String>,
    pub email: Option<(String, String)>,
    pub action: Option<(String, String)>,
}

pub struct Sent {
    pub sent: bool,
    pub reason: Option<String>,
    pub stored: bool,
    pub message_id: Option<String>,
}

pub struct Attached {
    pub file_name: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

// Many mail servers refuse an email over 10 MB, so a larger PDF goes by its link alone.
const ATTACHED_AT_MOST: usize = 10 * 1024 * 1024;

pub fn pdf_attached(file_name: String, bytes: Vec<u8>) -> Option<Attached> {
    (!bytes.is_empty() && bytes.len() <= ATTACHED_AT_MOST).then(|| Attached { file_name, content_type: "application/pdf".into(), bytes })
}

pub async fn send_to_contact(ctx: &Ctx, message: Message) -> Result<Sent, Error> {
    send_with_files(ctx, message, &[]).await
}

pub async fn send_with_files(ctx: &Ctx, message: Message, files: &[Attached]) -> Result<Sent, Error> {
    let mut input = Map::new();
    input.insert("contactId".into(), json!(message.contact_id));
    input.insert("channel".into(), json!(message.channel));
    if let Some(to) = message.to.as_ref().filter(|t| !t.is_empty()) {
        input.insert("to".into(), json!(to));
    }
    let body = match (&message.channel[..], &message.email) {
        ("email", Some((text, _))) => text.clone(),
        _ => message.body.clone(),
    };
    input.insert("body".into(), json!(body));
    input.insert("purpose".into(), json!("informational:receipts"));
    if message.channel == "email" {
        input.insert("subject".into(), json!(message.subject));
        if let Some((_, html)) = &message.email {
            input.insert("html".into(), json!(html));
        }
        input.insert(
            "system".into(),
            match &message.action {
                None => json!({}),
                Some((label, url)) => json!({ "action": { "label": label, "url": url } }),
            },
        );
        if !files.is_empty() {
            let given: Vec<Value> = files
                .iter()
                .map(|f| json!({ "fileName": f.file_name, "contentType": f.content_type, "contentBase64": base64::engine::general_purpose::STANDARD.encode(&f.bytes) }))
                .collect();
            input.insert("attachments".into(), Value::Array(given));
        }
    }
    let options = NestedCallOptions { key: message.key.clone(), ..NestedCallOptions::default() };
    let result = ctx.tools().call_with(SEND_MESSAGE, Value::Object(input), options).await?;
    match result {
        CallResult::Ok { data, .. } => {
            let message_id = data.get("id").and_then(Value::as_str).map(str::to_owned);
            if s(&data, "status").as_deref() == Some("blocked") {
                let reason = s(&data, "statusDetail").unwrap_or_else(|| "Not sent: the consent check stopped it.".into());
                Ok(Sent { sent: false, reason: Some(reason), stored: true, message_id })
            } else {
                Ok(Sent { sent: true, reason: None, stored: true, message_id })
            }
        }
        CallResult::Err(error) => {
            if error.code == ErrorCode::ApprovalRequired {
                return Err(error.into());
            }
            Ok(Sent { sent: false, reason: Some(error.message), stored: false, message_id: None })
        }
    }
}

pub fn call_error(result: CallResult) -> Result<Value, Error> {
    match result {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub fn business_event(ctx: &Ctx, type_: &str, sub_account_id: Option<&str>, data: Value) {
    let mut event = madops_base::context::BusinessEventInput::new(type_, crate::util::object(data));
    if let Some(sub) = sub_account_id.filter(|s| !s.is_empty()) {
        event.sub_account = LinePlace::SubAccount(sub.to_owned());
    }
    ctx.activity.event(event);
}

pub fn record_event(ctx: &Ctx, type_: &str, sub_account_id: Option<&str>, record_kind: &str, record_id: &str, data: Value) {
    let mut event = madops_base::context::BusinessEventInput::new(type_, crate::util::object(data));
    if let Some(sub) = sub_account_id.filter(|s| !s.is_empty()) {
        event.sub_account = LinePlace::SubAccount(sub.to_owned());
    }
    event.record_kind = Some(record_kind.to_owned());
    event.record_id = Some(record_id.to_owned());
    ctx.activity.event(event);
}

pub fn provider_error(error: madops_base::seams::payment_providers::ProviderError) -> Error {
    match error {
        madops_base::seams::payment_providers::ProviderError::Refusal(refusal) => Error::other(refusal.message),
        madops_base::seams::payment_providers::ProviderError::Failed(error) => error,
    }
}

pub async fn sql_one(db: &Db, sql: &str, params: &[Param]) -> Result<Option<Value>, Error> {
    Ok(db.query(sql, params).await?.first().map(|r| r.to_json()))
}

pub async fn sql_rows(db: &Db, sql: &str, params: &[Param]) -> Result<Vec<Value>, Error> {
    Ok(db.query(sql, params).await?.iter().map(|r| r.to_json()).collect())
}

pub fn visitor_on(kind: &'static str, field: &'static str) -> madops_base::tool::VisitorEntry {
    madops_base::tool::VisitorEntry {
        turnstile: false,
        token: Arc::new(move |input: &Value| input.get(field).and_then(Value::as_str).map(|value| madops_base::tool::PublicToken { kind: kind.to_owned(), value: value.to_owned() })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

pub fn visitor_page_on(kind: &'static str, field: &'static str) -> madops_base::tool::VisitorEntry {
    madops_base::tool::VisitorEntry { may_call: crate::checkout_theme::BUSINESS_LOGO_CALLS.to_vec(), ..visitor_on(kind, field) }
}

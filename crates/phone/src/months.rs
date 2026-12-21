// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Db, TxOptions};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::wallet_top_up_page;
use madops_base::record::{AfterProvider, EXAMPLE_ID};
use madops_base::seams::engine::{DUE_EVENTS, EventAt, ScheduledEventInput, due_event, due_events, schedule_event, still_due, take_due};
use madops_base::shared::js::{date_utc, parts};
use madops_base::shared::money::format;
use madops_base::tenant::{PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CostEstimate, GuidePrice, HeldReservation, ReserveRequest, Spends, Tool, ToolScope, UndoRule, WhenRefused, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::campaigns::{campaign_month_item, campaign_status};
use crate::common::{Deps, SETTINGS, call_tool, charge, event, guide_with, guided_at, here, missing_tool, phone_tool, priced_by};
use crate::numbers::{DISCONNECT_UNPAID, NUMBER, RECOVER_DAYS, gone, is_whats_app, release_at_carrier, release_number};
use crate::prices::{month_item_word, month_line};
use crate::store::{BoughtBack, LoadOptions, Obj, Where, load, reset_carrier_state};
use crate::tools::campaigns::{delete_campaign, withdraw_campaign};

pub const MONTHS_TOOL: &str = "phone.months.charge";
pub const MONTH_EVENT: &str = "phone.month-due";
pub const ARREARS_TOOL: &str = "phone.arrears.check";
pub const ARREARS_EVENT: &str = "phone.arrears-due";

pub fn bought_key(id: &str, at: &str) -> String {
    format!("number-month:{id}:bought:{at}")
}

pub fn moved_key(id: &str, version: i64) -> String {
    format!("number-month:{id}:moved:v{version}")
}

pub fn month_key(id: &str) -> String {
    format!("phone.month:{id}")
}

pub fn transfer_key(id: &str, version: i64) -> String {
    format!("phone.transfer:{id}:v{version}")
}

pub fn arrears_key(id: &str) -> String {
    format!("phone.arrears:{id}")
}

pub const ARREARS_WARN_MS: i64 = 30 * 86_400_000;
pub const ARREARS_NOTICE_MS: i64 = 7 * 86_400_000;
const CHECK_EVERY_MS: i64 = 86_400_000;
const CHECK_AFTER_MS: i64 = 3_600_000;
pub const ARREARS_READ: &str = "wallet.arrears.get";
const CAMPAIGN: &str = "campaign";

fn time() -> Schema {
    z::string().refine(|v: &Value| v.as_str().and_then(date_parse).is_some(), "a time")
}

pub fn month_data() -> Schema {
    z::object([
        ("kind", z::enumeration(&["number", "campaign"])),
        ("id", z::uuid()),
        ("item", z::string().min(1)),
        ("from", time()),
        ("n", z::number().int().min(0)),
        ("phase", z::enumeration(&["fund", "charge"]).optional()),
        ("key", z::string().min(1).max(200).optional()),
    ])
}

fn wallet_kind() -> Schema {
    z::enumeration(&["account", "sub-account"])
}

pub fn arrears_data() -> Schema {
    z::object([("id", z::uuid()), ("kind", z::literal("campaign").optional()), ("wallet", wallet_kind().optional()), ("since", time().optional()), ("releaseAt", time().optional())])
}

#[derive(Clone, Debug)]
pub struct MonthData {
    pub kind: String,
    pub id: String,
    pub item: String,
    pub from: String,
    pub n: i64,
    pub phase: Option<String>,
    pub key: Option<String>,
}

impl MonthData {
    fn parse(value: &Value) -> Option<Self> {
        let parsed = month_data().parse(value).ok()?;
        let text = |k: &str| parsed.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            kind: text("kind")?,
            id: text("id")?,
            item: text("item")?,
            from: text("from")?,
            n: parsed.get("n").and_then(Value::as_f64).map(|n| n as i64)?,
            phase: text("phase"),
            key: text("key"),
        })
    }

    fn month(&self) -> JsonObject {
        let mut out = JsonObject::new();
        out.insert("kind".into(), json!(self.kind));
        out.insert("id".into(), json!(self.id));
        out.insert("item".into(), json!(self.item));
        out.insert("from".into(), json!(self.from));
        out.insert("n".into(), json!(self.n));
        out
    }
}

fn days_in(year: i64, month0: i64) -> i64 {
    parts(date_utc(year, month0 + 1, 0, 0, 0, 0)).day
}

pub fn month_start(from: &str, n: i64) -> Option<i64> {
    let at = date_parse(from)?;
    if n == 0 {
        return Some(at);
    }
    let p = parts(at);
    let month0 = p.month - 1;
    let mut day = p.day;
    let mut k = 1;
    while k <= n && day > 28 {
        day = day.min(days_in(p.year, month0 + k));
        k += 1;
    }
    Some(date_utc(p.year, month0 + n, day, p.hour, p.minute, p.second) + p.ms)
}

pub fn next_month(from: &str, now: i64) -> i64 {
    let Some(at) = date_parse(from) else { return 1 };
    let a = parts(at);
    let t = parts(now);
    let mut n = 1.max((t.year - a.year) * 12 + t.month - a.month);
    while n > 1 && month_start(from, n - 1).is_some_and(|s| s > now) {
        n -= 1;
    }
    while month_start(from, n).is_some_and(|s| s <= now) {
        n += 1;
    }
    n
}

fn str_of<'a>(data: &'a JsonObject, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Value::as_str)
}

pub fn number_billed(n: Option<&Obj>) -> bool {
    n.is_some_and(|n| {
        let source = str_of(&n.data, "source");
        n.deleted_at.is_none() && str_of(&n.data, "status") == Some("active") && (source == Some("bought") || source == Some("ported")) && !is_whats_app(&n.data)
    })
}

fn campaign_billed(c: Option<&Obj>) -> bool {
    c.is_some_and(|c| {
        let status = campaign_status(&c.data);
        c.deleted_at.is_none() && (status == "approved" || status == "suspended")
    })
}

fn utc_day(at: i64) -> i64 {
    let p = parts(at);
    date_utc(p.year, p.month - 1, p.day, 0, 0, 0)
}

async fn campaign_item(db: &Db, where_: &Where, c: &Obj) -> Result<String, Error> {
    let brand = load(db, where_, "brand", str_of(&c.data, "brandId").unwrap_or(""), LoadOptions::default()).await?;
    let brand_type = brand.as_ref().and_then(|b| str_of(&b.data, "type")).unwrap_or("standard").to_owned();
    Ok(campaign_month_item(&brand_type, str_of(&c.data, "useCase").unwrap_or("")))
}

pub const FUND_AHEAD_MS: i64 = 3 * 86_400_000;

pub fn fund_at(start: i64) -> i64 {
    utc_day(start) - FUND_AHEAD_MS
}

fn number_item(data: &JsonObject, priced: Option<&dyn Fn(&str) -> bool>) -> String {
    month_item_word(str_of(data, "type").unwrap_or("local"), str_of(data, "country"), priced)
}

pub async fn plan_month(now: i64, db: &Db, data: &MonthData) -> Result<(), Error> {
    let Some(start) = month_start(&data.from, data.n) else { return Err(Error::other("Invalid time value")) };
    let fund = data.phase.is_none() && data.n > 0 && fund_at(start) > now;
    let mut month = data.month();
    month.insert("phase".into(), json!(if fund { "fund" } else { "charge" }));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some(if data.kind == "number" { NUMBER } else { CAMPAIGN }.to_owned()),
            record_id: Some(data.id.clone()),
            data: Some(month),
            now: Some(now),
            tool: Some(MONTHS_TOOL.to_owned()),
            ..ScheduledEventInput::new(month_key(&data.id), MONTH_EVENT, EventAt::Ms(if fund { fund_at(start) } else { start }))
        },
    )
    .await
}

pub struct Transfer {
    pub id: String,
    pub item: String,
}

pub async fn plan_transfer(now: i64, db: &Db, n: &Transfer, at: &str, version: i64) -> Result<(), Error> {
    let month = MonthData { kind: "number".into(), id: n.id.clone(), item: n.item.clone(), from: at.to_owned(), n: 0, phase: None, key: None };
    let mut data = month.month();
    data.insert("key".into(), json!(moved_key(&n.id, version)));
    data.insert("phase".into(), json!("charge"));
    let Some(at_ms) = date_parse(at) else { return Err(Error::other("Invalid time value")) };
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some(NUMBER.to_owned()),
            record_id: Some(n.id.clone()),
            data: Some(data),
            now: Some(now),
            tool: Some(MONTHS_TOOL.to_owned()),
            ..ScheduledEventInput::new(transfer_key(&n.id, version), MONTH_EVENT, EventAt::Ms(at_ms))
        },
    )
    .await?;
    plan_month(now, db, &MonthData { kind: "number".into(), id: n.id.clone(), item: n.item.clone(), from: at.to_owned(), n: 1, phase: None, key: None }).await
}

pub fn transfer_of(n: &Obj) -> Option<Transfer> {
    if number_billed(Some(n)) { Some(Transfer { id: n.id.clone(), item: number_item(&n.data, None) }) } else { None }
}

async fn plan_arrears(now: i64, db: &Db, data: &JsonObject, at: i64) -> Result<(), Error> {
    let id = str_of(data, "id").unwrap_or("").to_owned();
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some(NUMBER.to_owned()),
            record_id: Some(id.clone()),
            data: Some(data.clone()),
            now: Some(now),
            tool: Some(ARREARS_TOOL.to_owned()),
            ..ScheduledEventInput::new(arrears_key(&id), ARREARS_EVENT, EventAt::Ms(at))
        },
    )
    .await
}

pub async fn number_months(ctx: &Ctx, db: &Db, before: Option<&Obj>, after: &Obj) -> Result<(), Error> {
    if !number_billed(Some(after)) || number_billed(before) {
        return Ok(());
    }
    let months_from = str_of(&after.data, "monthsFrom");
    let charged = months_from.is_some() && months_from != before.and_then(|b| str_of(&b.data, "monthsFrom"));
    let from = months_from.map(str::to_owned).unwrap_or_else(|| iso_ms(ctx.now()));
    plan_month(ctx.now(), db, &MonthData { kind: "number".into(), id: after.id.clone(), item: number_item(&after.data, None), from, n: if charged { 1 } else { 0 }, phase: None, key: None }).await
}

pub async fn campaign_months(ctx: &Ctx, db: &Db, before: Option<&Obj>, after: &Obj) -> Result<(), Error> {
    if !campaign_billed(Some(after)) || campaign_billed(before) {
        return Ok(());
    }
    let where_ = after.where_();
    let item = campaign_item(db, &where_, after).await?;
    let from = str_of(&after.data, "approvedAt").map(str::to_owned).unwrap_or_else(|| iso_ms(ctx.now()));
    plan_month(ctx.now(), db, &MonthData { kind: "campaign".into(), id: after.id.clone(), item, from, n: 0, phase: None, key: None }).await
}

type Holds = HashMap<String, HashMap<String, (String, String)>>;

static UNDO_HOLDS: LazyLock<Mutex<Holds>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static UNDO_MOVES: LazyLock<Mutex<HashMap<String, HashMap<String, String>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub struct BoughtBackWith {
    pub deps: Deps,
}

impl BoughtBackWith {
    fn priced_item(&self, data: &JsonObject) -> String {
        let priced = priced_by(&self.deps);
        number_item(data, Some(&priced))
    }
}

fn hold_refused_message(data: &JsonObject, message: &str) -> ToolError {
    let name = str_of(data, "name").unwrap_or("the number");
    ToolError::new(ErrorCode::QuotaExceeded, format!("Putting {name} back buys it from the carrier again with a month charged at once, and {message}"))
}

#[async_trait]
impl BoughtBack for BoughtBackWith {
    fn move_back(&self, ctx: &Ctx, id: &str, data: &JsonObject, sub_account_id: &str, version: i64) -> AfterProvider {
        let at = iso_ms(ctx.now());
        if let Ok(mut moves) = UNDO_MOVES.lock() {
            moves.entry(ctx.activity.entry_id()).or_default().insert(id.to_owned(), at.clone());
        }
        let tenant = TenantContext::new(ctx.tenant.account_id.clone(), Some(sub_account_id.to_owned()), DUE_EVENTS.clone(), 1);
        let database = self.deps.platform.database.clone();
        let transfer = Transfer { id: id.to_owned(), item: number_item(data, None) };
        let now = ctx.now();
        Box::new(move || {
            Box::pin(async move { database.with_tenant(&tenant, &TxOptions::default(), move |tx| async move { plan_transfer(now, &tx, &transfer, &at, version).await }).await })
        })
    }

    fn moved_back(&self, ctx: &Ctx, id: &str, data: &JsonObject) -> JsonObject {
        let at = UNDO_MOVES.lock().ok().and_then(|moves| moves.get(&ctx.activity.entry_id()).and_then(|m| m.get(id).cloned()));
        match at {
            None => data.clone(),
            Some(at) => {
                let mut out = data.clone();
                out.insert("monthsFrom".into(), json!(at));
                out
            }
        }
    }

    async fn hold(&self, ctx: &Ctx, id: &str, data: &JsonObject, sub_account_id: Option<&str>) -> Result<(), Error> {
        let got = ctx.services.reserve(ReserveRequest { item: self.priced_item(data), units: 1.0, sub_account_id: sub_account_id.map(str::to_owned), hold_days: None }).await?;
        match got {
            Some(HeldReservation::Refused { message, .. }) => Err(hold_refused_message(data, &message).into()),
            Some(HeldReservation::Reserved { id: hold_id, item, .. }) => {
                if let Ok(mut holds) = UNDO_HOLDS.lock() {
                    holds.entry(ctx.activity.entry_id()).or_default().insert(id.to_owned(), (hold_id, item));
                }
                Ok(())
            }
            None => Ok(()),
        }
    }

    async fn repurchased(&self, ctx: &Ctx, db: &Db, id: &str, data: &JsonObject, sub_account_id: Option<&str>) -> Result<JsonObject, Error> {
        let item = self.priced_item(data);
        let months_from = iso_ms(ctx.now());
        let kept = UNDO_HOLDS.lock().ok().and_then(|holds| holds.get(&ctx.activity.entry_id()).and_then(|h| h.get(id).cloned()));
        let reservation_id = match kept {
            Some((hold_id, _)) => Some(hold_id),
            None => match ctx.services.reserve(ReserveRequest { item: item.clone(), units: 1.0, sub_account_id: sub_account_id.map(str::to_owned), hold_days: None }).await? {
                Some(HeldReservation::Reserved { id, .. }) => Some(id),
                _ => None,
            },
        };
        let mut usage = JsonObject::new();
        usage.insert("item".into(), json!(item));
        usage.insert("quantity".into(), json!(1));
        if let Some(country) = str_of(data, "country") {
            usage.insert("serviceLocation".into(), json!(country));
        }
        if let Some(reservation_id) = reservation_id {
            usage.insert("reservationId".into(), json!(reservation_id));
        }
        charge(ctx, &bought_key(id, &months_from), usage, sub_account_id.map(str::to_owned))?;
        plan_month(ctx.now(), db, &MonthData { kind: "number".into(), id: id.to_owned(), item, from: months_from.clone(), n: 1, phase: None, key: None }).await?;
        let mut with = data.clone();
        with.insert("monthsFrom".into(), json!(months_from));
        let mut back = reset_carrier_state(&with);
        back.shift_remove("releasedFor");
        Ok(back)
    }
}

const SHORT: [&str; 3] = ["wallet_empty", "client_wallet_empty", "account_paused"];

pub fn fee_owed_key(kind: &str, id: &str) -> String {
    format!("phone-fee-owed:{}:{id}", if kind == "number" { "phone-number" } else { "a2p-campaign" })
}

pub fn fee_released_key(id: &str) -> String {
    format!("phone-fee-released:phone-number:{id}")
}

async fn owners_of(db: &Db) -> Result<Vec<String>, Error> {
    let rows = db.query("SELECT user_id::text FROM account_user_roles WHERE account_id = tenancy.account_id() AND built_in = 'owner' ORDER BY user_id", &[]).await?;
    Ok(rows.iter().map(|r| r.string("user_id")).collect())
}

async fn billing_first(db: &Db) -> Result<&'static str, Error> {
    let rows = db.query("SELECT suspended_for::text AS why FROM accounts WHERE id = tenancy.account_id()", &[]).await?;
    let why = rows.first().and_then(|r| r.str("why"));
    Ok(match why.as_deref() {
        Some("unpaid") => "The Account is suspended until its open invoice is paid: pay it in billing first. ",
        Some("ended") => "The Account's Plan has ended: start a Plan in billing first. ",
        _ => "",
    })
}

async fn live(db: &Db, sub_account_id: &str) -> Result<bool, Error> {
    let rows = db.query("SELECT tenancy.sub_account_live(tenancy.account_id(), $1::uuid) AS live", madops_base::params![sub_account_id]).await?;
    Ok(rows.first().and_then(|r| r.bool("live")) == Some(true))
}

#[derive(Clone, Debug)]
struct Arrears {
    wallet: String,
    since: String,
    owed: Option<Value>,
}

async fn arrears_of(ctx: &Ctx) -> Result<Vec<Arrears>, Error> {
    let got = call_tool(ctx, ARREARS_READ, json!({}), None).await?;
    let data = match got {
        CallResult::Ok { data, .. } => data,
        error @ CallResult::Err(_) => {
            if missing_tool(&error) {
                return Ok(Vec::new());
            }
            let CallResult::Err(error) = error else { return Ok(Vec::new()) };
            return Err(error.into());
        }
    };
    Ok(data
        .get("arrears")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|a| Arrears {
                    wallet: a.get("wallet").and_then(Value::as_str).unwrap_or("").to_owned(),
                    since: a.get("since").and_then(Value::as_str).unwrap_or("").to_owned(),
                    owed: a.get("owed").cloned(),
                })
                .collect()
        })
        .unwrap_or_default())
}

fn top_up_by(owed: Option<&Value>) -> String {
    let amount = owed.and_then(|o| o.get("amountMicros")).and_then(Value::as_f64);
    match (owed, amount) {
        (Some(owed), Some(amount)) if amount > 0.0 => format!("by at least {}", format(amount as i64, owed.get("currency").and_then(Value::as_str).unwrap_or(""))),
        _ => "in full".to_owned(),
    }
}

struct WalletOf {
    name: &'static str,
    funding: JsonObject,
}

fn wallet_of(wallet: &str, where_: &Where) -> WalletOf {
    let sub = wallet == "sub-account";
    let mut funding = JsonObject::new();
    funding.insert(
        "fix".into(),
        json!({
            "label": "Top up the Wallet",
            "tool": if sub { "wallet.client-topups.create" } else { "wallet.topups.create" },
            "input": {},
            "url": wallet_top_up_page(if sub { where_.sub_account_id.as_deref() } else { None }),
        }),
    );
    funding.insert("right".into(), json!({ "module": "billing", "action": "create" }));
    if !sub {
        funding.insert("forAccount".into(), json!(true));
    }
    WalletOf { name: if sub { "the Sub-account Wallet" } else { "the Account's Wallet" }, funding }
}

enum Due {
    Charge { item: String, name: String, usage_key: String, service_location: Option<String> },
    Pause,
    Stop,
}

fn iso_day(at: i64) -> String {
    iso_ms(at).chars().take(10).collect()
}

async fn due_of(db: &Db, where_: &Where, d: &MonthData, start: i64, now: i64, priced: &(dyn Fn(&str) -> bool + Sync)) -> Result<Due, Error> {
    if d.kind == "number" {
        let n = load(db, where_, NUMBER, &d.id, LoadOptions { trash: true, lock: false }).await?;
        if let Some(key) = &d.key {
            return Ok(Due::Charge {
                item: month_line(&d.item, priced),
                name: n.as_ref().and_then(|n| str_of(&n.data, "name")).unwrap_or("the number moved here").to_owned(),
                usage_key: key.clone(),
                service_location: n.as_ref().and_then(|n| str_of(&n.data, "country")).map(str::to_owned),
            });
        }
        let Some(n) = n else { return Ok(Due::Stop) };
        let charged = Due::Charge {
            item: number_item(&n.data, Some(priced)),
            name: str_of(&n.data, "name").unwrap_or("").to_owned(),
            usage_key: format!("number-month:{}:{}", n.id, iso_day(start)),
            service_location: str_of(&n.data, "country").map(str::to_owned),
        };
        let source = str_of(&n.data, "source");
        let ours = n.deleted_at.is_none() && (source == Some("bought") || source == Some("ported")) && !is_whats_app(&n.data);
        let released = str_of(&n.data, "status") == Some("released");
        if ours && released && let Some(released_at) = str_of(&n.data, "releasedAt") && date_parse(released_at).is_some_and(|at| at > start) {
            return Ok(charged);
        }
        if ours && released && !gone(&n.data, now) {
            return Ok(Due::Pause);
        }
        return Ok(if number_billed(Some(&n)) { charged } else { Due::Stop });
    }
    let c = load(db, where_, CAMPAIGN, &d.id, LoadOptions::default()).await?;
    let Some(c) = c.filter(|c| campaign_billed(Some(c))) else { return Ok(Due::Stop) };
    Ok(Due::Charge {
        item: campaign_item(db, where_, &c).await?,
        name: format!("the {} A2P campaign", str_of(&c.data, "useCase").unwrap_or("")),
        usage_key: format!("a2p-campaign-month:{}:{}", c.id, iso_ms(start).chars().take(7).collect::<String>()),
        service_location: Some("US".to_owned()),
    })
}

struct Billed {
    kind: &'static str,
    obj: Obj,
    name: String,
}

async fn billed_here(db: &Db, where_: &Where, kind: &str, id: &str, lock: bool) -> Result<Option<Billed>, Error> {
    if kind == "number" {
        let n = load(db, where_, NUMBER, id, LoadOptions { lock, trash: false }).await?;
        return Ok(n.filter(|n| number_billed(Some(n))).map(|n| Billed { kind: "number", name: str_of(&n.data, "name").unwrap_or("").to_owned(), obj: n }));
    }
    let c = load(db, where_, CAMPAIGN, id, LoadOptions { lock, trash: false }).await?;
    Ok(c.filter(|c| campaign_billed(Some(c))).map(|c| Billed { kind: "campaign", name: format!("the {} A2P campaign", str_of(&c.data, "useCase").unwrap_or("")), obj: c }))
}

async fn others_due_by(db: &Db, where_: &Where, d: &MonthData, start: i64, priced: &(dyn Fn(&str) -> bool + Sync)) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    for e in due_events(db, "phone.month:").await? {
        if e.key == month_key(&d.id) {
            continue;
        }
        let Some(m) = MonthData::parse(&Value::Object(e.data.clone())) else { continue };
        let Some(m_start) = month_start(&m.from, m.n) else { continue };
        if utc_day(m_start) > utc_day(start) {
            continue;
        }
        if m.kind == "campaign" {
            out.push(m.item);
            continue;
        }
        let n = load(db, where_, NUMBER, &m.id, LoadOptions::default()).await?;
        if let Some(n) = n.filter(|n| number_billed(Some(n))) {
            out.push(number_item(&n.data, Some(priced)));
        }
    }
    Ok(out)
}

fn about_of(kind: &str, id: &str) -> JsonObject {
    let mut about = JsonObject::new();
    about.insert(if kind == "number" { "numberId" } else { "campaignId" }.into(), json!(id));
    about
}

fn with(mut base: JsonObject, more: &[(&str, Value)]) -> Value {
    for (k, v) in more {
        base.insert((*k).to_owned(), v.clone());
    }
    Value::Object(base)
}

fn outcome(id: Option<&str>, outcome: &str) -> Value {
    json!({ "id": id, "outcome": outcome })
}

enum Hold {
    Held(String, String),
    Refused(String),
    Nothing,
}

async fn reserve_one(ctx: &Ctx, item: &str) -> Result<Hold, Error> {
    Ok(match ctx.services.reserve(ReserveRequest { item: item.to_owned(), units: 1.0, sub_account_id: None, hold_days: None }).await? {
        Some(HeldReservation::Refused { reason, .. }) => Hold::Refused(reason),
        Some(HeldReservation::Reserved { id, item, .. }) => Hold::Held(id, item),
        None => Hold::Nothing,
    })
}

fn kept(ctx: &Ctx, value: Value) -> Result<Value, Error> {
    ctx.activity.keep();
    Ok(value)
}

async fn months(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let place = here(&ctx)?;
    let (db, where_) = (place.db, place.where_.clone());
    let event_id = input.get("eventId").and_then(Value::as_str).unwrap_or("").to_owned();
    if !take_due(db, &event_id).await? {
        return kept(&ctx, outcome(None, "none"));
    }
    let Some(d) = MonthData::parse(input.get("data").unwrap_or(&Value::Null)) else { return kept(&ctx, outcome(None, "none")) };
    let Some(start) = month_start(&d.from, d.n) else { return Err(Error::other("Invalid time value")) };
    let priced = priced_by(&deps);
    let due = due_of(db, &where_, &d, start, deps.now(), &priced).await?;
    let key = fee_owed_key(&d.kind, &d.id);
    let about = about_of(&d.kind, &d.id);
    let base = MonthData { item: if let Due::Charge { item, .. } = &due { item.clone() } else { d.item.clone() }, phase: None, key: None, ..d.clone() };

    let mut holds: Vec<(String, String)> = Vec::new();
    let mut refused: Option<String> = None;
    let uncharged = |what: &str| -> Value {
        event(&ctx, &format!("phone.{}.months-{what}", d.kind), with(about.clone(), &[("attentionResolved", json!(key))]), Some(&d.id));
        outcome(Some(&d.id), what)
    };

    if d.phase.as_deref() == Some("fund") {
        plan_month(ctx.now(), db, &MonthData { phase: Some("charge".into()), ..base.clone() }).await?;
        let Due::Charge { item, name, .. } = &due else { return kept(&ctx, outcome(Some(&d.id), "funded")) };
        let mut items = vec![item.clone()];
        items.extend(others_due_by(db, &where_, &d, start, &priced).await?);
        for item in &items {
            match reserve_one(&ctx, item).await? {
                Hold::Held(id, item) => holds.push((id, item)),
                Hold::Refused(reason) => {
                    refused = Some(reason);
                    break;
                }
                Hold::Nothing => break,
            }
        }
        let reason = refused.clone();
        let Some(reason) = reason.filter(|r| SHORT.contains(&r.as_str())) else { return kept(&ctx, outcome(Some(&d.id), "funded")) };
        if !due_events(db, &arrears_key(&d.id)).await?.is_empty() {
            return kept(&ctx, outcome(Some(&d.id), "funded"));
        }
        for (i, (hold_id, hold_item)) in holds.iter().enumerate() {
            let mut usage = JsonObject::new();
            usage.insert("item".into(), json!(hold_item));
            usage.insert("quantity".into(), json!(0));
            usage.insert("reservationId".into(), json!(hold_id));
            charge(&ctx, &format!("month:{event_id}:{i}"), usage, None)?;
        }
        let wallet = wallet_of(if reason == "client_wallet_empty" { "sub-account" } else { "account" }, &where_);
        let day = iso_day(start);
        let mut attention = JsonObject::new();
        attention.insert("key".into(), json!(key));
        attention.insert("kind".into(), json!("phone-fee-owed"));
        attention.insert("title".into(), json!(format!("Fund the Wallet for {name}'s monthly fee by {day}")));
        attention.insert(
            "detail".into(),
            json!(format!("Not enough in {} now. An unpaid fee stays owed, and texts and calls wait until a top-up.", wallet.name)),
        );
        attention.insert("about".into(), json!({ "kind": if d.kind == "number" { "phone-number" } else { "a2p-campaign" }, "id": d.id }));
        for (k, v) in wallet.funding {
            attention.insert(k, v);
        }
        attention.insert("deadline".into(), json!(iso_ms(start)));
        event(&ctx, &format!("phone.{}.month-unfunded", d.kind), with(about.clone(), &[("month", json!(iso_ms(start))), ("attention", Value::Object(attention))]), Some(&d.id));
        return Ok(outcome(Some(&d.id), "short"));
    }
    let (item, usage_key, service_location) = match &due {
        Due::Stop => return Ok(uncharged("stopped")),
        Due::Pause => {
            if d.key.is_none() {
                plan_month(ctx.now(), db, &MonthData { n: d.n + 1, ..base.clone() }).await?;
            }
            return Ok(uncharged("paused"));
        }
        Due::Charge { item, usage_key, service_location, .. } => (item.clone(), usage_key.clone(), service_location.clone()),
    };
    if d.key.is_none() {
        plan_month(ctx.now(), db, &MonthData { n: d.n + 1, ..base.clone() }).await?;
    }
    let held = match reserve_one(&ctx, &item).await? {
        Hold::Held(id, item) => Some((id, item)),
        _ => None,
    };
    let mut usage = JsonObject::new();
    usage.insert("item".into(), json!(item));
    usage.insert("quantity".into(), json!(1));
    usage.insert("happenedAt".into(), json!(iso_ms(start)));
    if let Some(location) = &service_location {
        usage.insert("serviceLocation".into(), json!(location));
    }
    if let Some((hold_id, _)) = &held {
        usage.insert("reservationId".into(), json!(hold_id));
    }
    charge(&ctx, &usage_key, usage, None)?;
    if held.is_some() {
        event(&ctx, &format!("phone.{}.month-charged", d.kind), with(about.clone(), &[("month", json!(iso_ms(start))), ("attentionResolved", json!(key))]), Some(&d.id));
        return Ok(outcome(Some(&d.id), "charged"));
    }
    if due_events(db, &arrears_key(&d.id)).await?.is_empty() {
        let mut data = JsonObject::new();
        data.insert("id".into(), json!(d.id));
        if d.kind == "campaign" {
            data.insert("kind".into(), json!("campaign"));
        }
        plan_arrears(ctx.now(), db, &data, ctx.now() + CHECK_AFTER_MS).await?;
    }
    event(&ctx, &format!("phone.{}.month-charged", d.kind), with(about.clone(), &[("month", json!(iso_ms(start)))]), Some(&d.id));
    Ok(outcome(Some(&d.id), "charged"))
}

fn day_of_ms(at: i64) -> String {
    iso_day(at)
}

async fn arrears(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let none = |ctx: &Ctx| kept(ctx, outcome(None, "none"));
    let place = here(&ctx)?;
    let (mut db, mut where_) = (place.db, place.where_.clone());
    let event_id = input.get("eventId").and_then(Value::as_str).unwrap_or("").to_owned();
    let parsed = arrears_data().parse(input.get("data").unwrap_or(&Value::Null));
    let Ok(Value::Object(d)) = parsed else {
        take_due(db, &event_id).await?;
        return none(&ctx);
    };
    let id = str_of(&d, "id").unwrap_or("").to_owned();
    let kind = str_of(&d, "kind").unwrap_or("number").to_owned();
    let d_wallet = str_of(&d, "wallet").map(str::to_owned);
    let d_since = str_of(&d, "since").map(str::to_owned);
    let d_release_at = str_of(&d, "releaseAt").map(str::to_owned);
    let now = ctx.now();
    if !still_due(db, &event_id).await? {
        return none(&ctx);
    }
    if let Some(sub) = where_.sub_account_id.clone()
        && !live(db, &sub).await?
    {
        if !take_due(db, &event_id).await? {
            return none(&ctx);
        }
        plan_arrears(now, db, &d, now + CHECK_EVERY_MS).await?;
        return kept(&ctx, outcome(Some(&id), "none"));
    }
    let oldest = arrears_of(&ctx).await?.into_iter().next();
    let same = oldest.as_ref().is_some_and(|o| Some(&o.wallet) == d_wallet.as_ref() && Some(&o.since) == d_since.as_ref());
    let releasing = same && d_release_at.as_deref().and_then(date_parse).is_some_and(|at| now >= at);
    if releasing {
        let held = billed_here(db, &where_, &kind, &id, false).await?;
        if let Some(held) = &held {
            if held.kind == "number" {
                release_at_carrier(&ctx, &deps, std::slice::from_ref(&held.obj)).await?;
            }
            if held.kind == "campaign" && campaign_status(&held.obj.data) != "suspended" {
                withdraw_campaign(&ctx, &deps, db, &where_, &held.obj).await?;
            }
        }
        let again = here(&ctx)?;
        db = again.db;
        where_ = again.where_;
    }
    if !take_due(db, &event_id).await? {
        return none(&ctx);
    }
    let key = fee_owed_key(&kind, &id);
    let told = d_since.is_some();
    let about = about_of(&kind, &id);
    let Some(held) = billed_here(db, &where_, &kind, &id, true).await? else {
        if !told {
            return kept(&ctx, outcome(Some(&id), "stopped"));
        }
        event(&ctx, &format!("phone.{kind}.arrears-ended"), with(about, &[("attentionResolved", json!(key))]), Some(&id));
        return Ok(outcome(Some(&id), "stopped"));
    };
    let name = held.name.clone();
    let owners = owners_of(db).await?;
    let notify = |title: &str, body: &str| -> Vec<(&'static str, Value)> {
        if owners.is_empty() { Vec::new() } else { vec![("notify", json!({ "userIds": owners, "kind": "phone.fee-overdue", "title": title, "body": body, "recordId": id, "recordKind": if kind == "number" { "phone-number" } else { "a2p-campaign" } }))] }
    };

    if releasing && let (Some(wallet_kind), Some(since)) = (&d_wallet, &d_since) {
        let wallet = wallet_of(wallet_kind, &where_);
        if held.kind == "number" {
            release_number(&ctx, db, &held.obj, &deps, true).await?;
            let title = format!("{name} was released: its carrier fees went unpaid");
            let body = format!("Its calls and texts stopped. {}Top up {}, then restore it from Phone numbers within {RECOVER_DAYS} days to keep it.", billing_first(db).await?, wallet.name);
            let mut data = JsonObject::new();
            data.insert("numberId".into(), json!(id));
            data.insert("number".into(), held.obj.data.get("number").cloned().unwrap_or(Value::Null));
            data.insert("unpaidSince".into(), json!(since));
            data.insert("attentionResolved".into(), json!(key));
            event(&ctx, "phone.number.released", with(data, &notify(&title, &body)), Some(&id));
            let mut attention = JsonObject::new();
            attention.insert("key".into(), json!(fee_released_key(&id)));
            attention.insert("kind".into(), json!("phone-fee-released"));
            attention.insert("title".into(), json!(title));
            attention.insert("detail".into(), json!(body));
            attention.insert("about".into(), json!({ "kind": "phone-number", "id": id }));
            for (k, v) in wallet.funding {
                attention.insert(k, v);
            }
            event(&ctx, "phone.number.fee-released", json!({ "numberId": id, "attention": attention }), Some(&id));
            return Ok(outcome(Some(&id), "released"));
        }
        if campaign_status(&held.obj.data) != "suspended" {
            let _ = delete_campaign(&ctx, &deps, db, &where_, &held.obj).await?;
            let title = format!("{name} was deleted: its carrier fees went unpaid");
            let body = format!("Its numbers left it, and their texts to US numbers stopped. Top up {} and register a campaign again to text US numbers; it is vetted and charged again.", wallet.name);
            let mut data = JsonObject::new();
            data.insert("campaignId".into(), json!(id));
            data.insert("attentionResolved".into(), json!(key));
            event(&ctx, "phone.campaign.fee-deleted", with(data, &notify(&title, &body)), Some(&id));
            return Ok(outcome(Some(&id), "deleted"));
        }
        plan_arrears(now, db, &d, now + CHECK_EVERY_MS).await?;
        return kept(&ctx, outcome(Some(&id), "warned"));
    }
    let Some(oldest) = oldest else {
        if !told {
            return kept(&ctx, outcome(Some(&id), "paid"));
        }
        event(&ctx, &format!("phone.{kind}.arrears-ended"), with(about, &[("attentionResolved", json!(key))]), Some(&id));
        return Ok(outcome(Some(&id), "paid"));
    };
    let wallet = wallet_of(&oldest.wallet, &where_);
    let shown = oldest.owed.clone();
    let mut tell = JsonObject::new();
    tell.insert("id".into(), json!(id));
    if let Some(k) = d.get("kind") {
        tell.insert("kind".into(), k.clone());
    }
    tell.insert("wallet".into(), json!(oldest.wallet));
    tell.insert("since".into(), json!(oldest.since));
    let subject = json!({ "kind": if kind == "number" { "phone-number" } else { "a2p-campaign" }, "id": id });
    let ends = if kind == "number" {
        format!("{name} is released: its calls and texts stop, and it can be restored for {RECOVER_DAYS} days after")
    } else {
        format!("{name} is deleted at the carriers: its numbers leave it and their texts to US numbers stop, and one registered again is vetted and charged again")
    };
    if same && let Some(release_at) = &d_release_at {
        let mut next = tell.clone();
        next.insert("releaseAt".into(), json!(release_at));
        let Some(release_ms) = date_parse(release_at) else { return Err(Error::other("Invalid time value")) };
        plan_arrears(now, db, &next, (now + CHECK_EVERY_MS).min(release_ms)).await?;
        return kept(&ctx, outcome(Some(&id), "warned"));
    }
    let Some(since_ms) = date_parse(&oldest.since) else { return Err(Error::other("Invalid time value")) };
    if now >= since_ms + ARREARS_WARN_MS {
        let release_at = now + ARREARS_NOTICE_MS;
        let title = format!("{name} will be {} on {}: {} owes its carrier fees", if kind == "number" { "released" } else { "deleted" }, day_of_ms(release_at), wallet.name);
        let first = billing_first(db).await?;
        let body = |owed: Option<&Value>| {
            format!("{first}Top up {} {} by {}, or {ends}.", wallet.name, top_up_by(owed), day_of_ms(release_at))
        };
        let mut attention = JsonObject::new();
        attention.insert("key".into(), json!(key));
        attention.insert("kind".into(), json!("phone-fee-owed"));
        attention.insert("title".into(), json!(title));
        attention.insert("detail".into(), json!(body(shown.as_ref())));
        attention.insert("about".into(), subject);
        for (k, v) in wallet.funding {
            attention.insert(k, v);
        }
        attention.insert("deadline".into(), json!(iso_ms(release_at)));
        let mut more = vec![("attention", Value::Object(attention))];
        more.extend(notify(&title, &body(oldest.owed.as_ref())));
        event(&ctx, &format!("phone.{kind}.fee-overdue"), with(about, &more), Some(&id));
        let mut next = tell.clone();
        next.insert("releaseAt".into(), json!(iso_ms(release_at)));
        plan_arrears(now, db, &next, (now + CHECK_EVERY_MS).min(release_at)).await?;
        return Ok(outcome(Some(&id), "warned"));
    }
    plan_arrears(now, db, &tell, (now + CHECK_EVERY_MS).min(since_ms + ARREARS_WARN_MS)).await?;
    if same {
        return kept(&ctx, outcome(Some(&id), "owed"));
    }
    let title = format!("The monthly fee for {name} is owed");
    let first = billing_first(db).await?;
    let body = |owed: Option<&Value>| {
        format!(
            "Owed since {}. {first}Top up {} {}: until then texts and calls wait, and after 30 days owed {name} is {}.",
            iso_day(since_ms),
            wallet.name,
            top_up_by(owed),
            if kind == "number" { "released" } else { "deleted" }
        )
    };
    let mut attention = JsonObject::new();
    attention.insert("key".into(), json!(key));
    attention.insert("kind".into(), json!("phone-fee-owed"));
    attention.insert("title".into(), json!(title));
    attention.insert("detail".into(), json!(body(shown.as_ref())));
    attention.insert("about".into(), subject);
    for (k, v) in wallet.funding {
        attention.insert(k, v);
    }
    event(&ctx, &format!("phone.{kind}.fee-owed"), with(about, &[("attention", Value::Object(attention))]), Some(&id));
    Ok(outcome(Some(&id), "owed"))
}

fn month_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let guide = guide_with(price);
    let amount = MonthData::parse(input.get("data").unwrap_or(&Value::Null)).and_then(|d| guided_at(guide.as_ref(), &d.item, 1.0)).unwrap_or(0);
    CostEstimate { amount_micros: amount, currency: "USD".into(), description: "A month the carrier bills".into() }
}

fn months_tool() -> Tool {
    phone_tool(Tool {
        name: MONTHS_TOOL,
        title: "Charge a monthly carrier fee",
        description: "For the platform's timers only: charges the Wallet the month the carrier bills us for a number while it is held, or for an A2P campaign while it is approved, and plans the next. A month the Wallet cannot cover is charged all the same, as the carrier bills it, and the Wallet keeps it owed; the business is told ahead in Needs attention.",
        input: due_event(),
        output: z::object([("id", z::uuid().nullable()), ("outcome", z::enumeration(&["funded", "short", "charged", "paused", "stopped", "none"]))]),
        scope: ToolScope::SubAccount,
        tables: vec!["engine.scheduled_event", "phone.objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A month the carrier billed cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: SETTINGS,
        settles: true,
        spends: Some(Spends { estimate: Arc::new(month_estimate), reserve: None, when_refused: Some(WhenRefused::Handler), named: None }),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": MONTH_EVENT, "recordKind": NUMBER, "recordId": EXAMPLE_ID, "data": { "kind": "number", "id": EXAMPLE_ID, "item": "number.local.month", "from": "2026-10-09T09:00:00.000Z", "n": 1 }, "activityId": null, "occurredAt": "2026-11-09T09:00:00.000Z" })],
        handler: handler(months),
        ..Tool::default()
    })
}

fn arrears_tool() -> Tool {
    phone_tool(Tool {
        name: ARREARS_TOOL,
        title: "Act on a Wallet's arrears for a number or campaign",
        description: "For the platform's timers only: while the Wallet that pays for a number or an A2P campaign is in arrears (carrier fees deferred, or a balance below zero from them), says so in Needs attention; after 30 days without a break it warns, in Needs attention and by a Notification to the Account's Owners, and 7 days after the warning, if the same arrears still stand, releases the number (restorable for 10 days) or deletes the campaign at the carriers (one they suspended they end themselves). Paying the arrears off in full ends them. It runs in a paused Sub-account too; in one in its Account's trash it does nothing, and looks again a day later.",
        input: due_event(),
        output: z::object([("id", z::uuid().nullable()), ("outcome", z::enumeration(&["owed", "warned", "released", "deleted", "paid", "stopped", "none"]))]),
        scope: ToolScope::SubAccount,
        tables: vec!["engine.scheduled_event", "phone.objects"],
        includes: vec![DISCONNECT_UNPAID, ARREARS_READ],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A number released at the carrier is restored from Phone numbers, as its notice says; a campaign deleted there is registered again."),
        principals: vec![PrincipalKind::System],
        permission: SETTINGS,
        settles: true,
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ARREARS_EVENT, "recordKind": NUMBER, "recordId": EXAMPLE_ID, "data": { "id": EXAMPLE_ID }, "activityId": null, "occurredAt": "2026-11-09T09:00:00.000Z" })],
        handler: handler(arrears),
        ..Tool::default()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![months_tool(), arrears_tool()]
}

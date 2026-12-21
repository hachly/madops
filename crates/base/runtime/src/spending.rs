// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use futures::FutureExt;
use madops_base_core::context::{BusinessEventInput, Place};
use madops_base_core::db::Db;
use madops_base_core::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base_core::json::js_number;
use madops_base_core::permission::{ApprovedWallet, GrantSpend, RequestCovers};
use madops_base_core::outbox::{ActionInput, AppendOptions, TOKEN_USAGE_RECORDED, append_action};
use madops_base_core::reservations::{HoldRef, ReserveAsk, Reservations, Reserved};
use madops_base_core::tenant::TenantContext;
use madops_base_core::tool::{ActionClass, CostEstimate, HeldReservation, SensitiveKind, WhenRefused};
use madops_base_schema::{self as z, MAX_SAFE_INTEGER};
use serde_json::{Value, json};

use crate::call::{Fail, Kept, Prepared, Recorder, Scope, lock};
use crate::runtime::{Runtime, WALLET_REFUSED_ACTION};

const USAGE_RECORDED: &str = "usage.recorded";
const USAGE_KEY: &str = r"^[a-z][a-z0-9-]*:\S{1,200}$";
const USAGE_KEY_SAID: &str = "starts with the module name and a colon, with no spaces";

fn usage_record() -> &'static z::Schema {
    static SCHEMA: OnceLock<z::Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let count = || z::number().int().min(0).max(MAX_SAFE_INTEGER);
        z::object([
            ("key", z::string().regex(USAGE_KEY, Some(USAGE_KEY_SAID))),
            ("item", z::string().regex(r"^[a-z0-9][a-z0-9.-]{0,63}$", None)),
            ("quantity", count()),
            ("quantityOut", count().optional()),
            ("quantityCached", count().optional()),
            ("direction", z::enumeration(&["outbound", "inbound"]).optional()),
            ("reservationId", z::uuid().optional()),
            ("provider", z::string().min(1).max(64).optional()),
            ("providerRef", z::string().min(1).max(200).optional()),
            ("happenedAt", z::bounded_offset_instant().optional()),
            ("serviceLocation", z::string().min(1).max(64).optional()),
            ("jurisdiction", z::string().min(1).max(64).optional()),
            ("ownAccount", z::literal(true).optional()),
            ("replaces", z::string().regex(USAGE_KEY, Some(USAGE_KEY_SAID)).optional()),
        ])
    })
}

pub(crate) fn wallet_hold_key(reservation_id: &str) -> String {
    format!("reservation:{reservation_id}")
}

pub(crate) fn micros(amount: i64, currency: &str) -> String {
    let sign = if amount < 0 { "-" } else { "" };
    let all = amount.unsigned_abs();
    let (whole, part) = (all / 1_000_000, all % 1_000_000);
    let shown = if part == 0 { whole.to_string() } else { format!("{whole}.{}", format!("{part:06}").trim_end_matches('0')) };
    format!("{sign}{shown} {currency}")
}

#[derive(Clone, Debug)]
pub(crate) struct GrantHold {
    pub grant_id: String,
    pub key: String,
    pub tenant: TenantContext,
    pub restore: Option<i64>,
}

#[derive(Clone, Debug)]
struct WalletShare {
    amount: i64,
    tenant: TenantContext,
    sub_account_id: Option<String>,
}

#[derive(Clone, Debug)]
struct OwnHold {
    key: String,
    amount: i64,
    tenant: TenantContext,
}

pub(crate) struct TallyState {
    pub spend: GrantSpend,
    pub held: i64,
    real: i64,
    guide: i64,
    wallet: Vec<(String, WalletShare)>,
    moved: i64,
    reported: bool,
    so_far: Vec<(String, i64)>,
    holds: Vec<OwnHold>,
    pub past: Option<Arc<PastHold>>,
    approval_id: Option<String>,
}

impl TallyState {
    fn share(&self, id: &str) -> Option<&WalletShare> {
        self.wallet.iter().find(|(one, _)| one == id).map(|(_, share)| share)
    }

    fn set_share(&mut self, id: &str, share: WalletShare) {
        match self.wallet.iter_mut().find(|(one, _)| one == id) {
            Some((_, had)) => *had = share,
            None => self.wallet.push((id.to_owned(), share)),
        }
    }

    fn set_so_far(&mut self, id: &str, amount: i64) {
        match self.so_far.iter_mut().find(|(one, _)| one == id) {
            Some((_, had)) => *had = amount,
            None => self.so_far.push((id.to_owned(), amount)),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Tally(Arc<Mutex<TallyState>>);

impl Tally {
    fn new(spend: GrantSpend, approval_id: Option<String>) -> Self {
        Self(Arc::new(Mutex::new(TallyState {
            spend,
            held: 0,
            real: 0,
            guide: 0,
            wallet: Vec::new(),
            moved: 0,
            reported: false,
            so_far: Vec::new(),
            holds: Vec::new(),
            past: None,
            approval_id,
        })))
    }

    pub fn same(&self, other: &Tally) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn state(&self) -> MutexGuard<'_, TallyState> {
        lock(&self.0)
    }

    pub fn grant_id(&self) -> String {
        self.state().spend.grant_id.clone()
    }

    pub fn at(&self) -> PutBack {
        let state = self.state();
        PutBack {
            tally: self.clone(),
            held: state.held,
            real: state.real,
            guide: state.guide,
            moved: state.moved,
            reported: state.reported,
            holds: state.holds.len(),
            wallet: state.wallet.clone(),
            so_far: state.so_far.clone(),
        }
    }
}

pub(crate) struct PutBack {
    tally: Tally,
    held: i64,
    real: i64,
    guide: i64,
    moved: i64,
    reported: bool,
    holds: usize,
    wallet: Vec<(String, WalletShare)>,
    so_far: Vec<(String, i64)>,
}

impl PutBack {
    pub fn apply(&self) {
        let mut state = self.tally.state();
        state.held = self.held;
        state.real = self.real;
        state.guide = self.guide;
        state.moved = self.moved;
        state.reported = self.reported;
        state.wallet = self.wallet.clone();
        state.so_far = self.so_far.clone();
        state.holds.truncate(self.holds);
    }
}

pub(crate) struct PastHold {
    pub tally: Tally,
    pub needs: NeedsPerson,
    pub before_handler: AtomicBool,
    pub covers: Mutex<Option<RequestCovers>>,
}

impl PastHold {
    fn new(tally: &Tally, costs: &str, left: &str, cost: CostEstimate) -> Self {
        let (approved, approved_micros, grant_id) = {
            let state = tally.state();
            (state.spend.approved, state.spend.approved_micros, state.spend.grant_id.clone())
        };
        let message = if approved {
            format!(
                "{costs}, more than the {} a person approved and more than Grant {grant_id} has left to spend ({left} of its cap), so a person must approve it again.",
                micros(approved_micros.unwrap_or(0), &cost.currency)
            )
        } else {
            format!("{costs}, more than Grant {grant_id} has left to spend ({left} of its cap), so a person must approve it.")
        };
        Self {
            tally: tally.clone(),
            needs: NeedsPerson { kind: SensitiveKind::MoneyAboveCap, message, count: None, cost: Some(cost), later: false },
            before_handler: AtomicBool::new(false),
            covers: Mutex::new(None),
        }
    }

    pub fn before_handler(&self) -> bool {
        self.before_handler.load(Ordering::SeqCst)
    }

    pub fn covers(&self) -> Option<RequestCovers> {
        lock(&self.covers).clone()
    }
}

pub(crate) fn past_of(scope: &Scope, error: &Error) -> Option<Arc<PastHold>> {
    let Error::NeedsPerson(needs) = error else { return None };
    lock(&scope.past_holds)
        .iter()
        .rev()
        .find(|past| past.needs.kind == needs.kind && past.needs.message == needs.message && past.needs.cost == needs.cost && past.needs.count == needs.count)
        .cloned()
}

pub(crate) fn past_of_fail(scope: &Scope, fail: &Fail) -> Option<Arc<PastHold>> {
    match fail {
        Fail::Error(error) => past_of(scope, error),
        _ => None,
    }
}

fn thrown(scope: &Scope, past: PastHold) -> Error {
    let error = Error::NeedsPerson(past.needs.clone());
    lock(&scope.past_holds).push(Arc::new(past));
    error
}

#[derive(Clone, Debug)]
pub(crate) struct WalletHold {
    pub tenant: TenantContext,
    pub id: String,
    pub key: String,
    pub item: String,
    pub sub_account_id: Option<String>,
}

pub(crate) fn held_by(tenant: &TenantContext, own: Option<&HeldReservation>, reserved: &[HeldReservation]) -> Vec<WalletHold> {
    own.into_iter()
        .chain(reserved.iter())
        .filter_map(|hold| match hold {
            HeldReservation::Reserved { id, key, item, sub_account_id, .. } => {
                Some(WalletHold { tenant: tenant.clone(), id: id.clone(), key: key.clone(), item: item.clone(), sub_account_id: sub_account_id.clone() })
            }
            HeldReservation::Refused { .. } => None,
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct Spending {
    pub grant_holds: Vec<GrantHold>,
    pub wallet_holds: Vec<WalletHold>,
    pub tally: Option<Tally>,
    pub tallies: Vec<Tally>,
    pub held: Option<HeldReservation>,
    pub reserved: Vec<HeldReservation>,
    pub hand_back: Option<VecDeque<HeldReservation>>,
    pub refused_here: Option<HeldReservation>,
}

#[derive(Default)]
pub(crate) struct Add {
    pub cost: Option<CostEstimate>,
    pub reservation: Option<(String, Option<String>)>,
    pub guide: Option<CostEstimate>,
    pub spent: bool,
    pub up_to: Option<i64>,
}

fn spend_for(spend: &GrantSpend, total: i64, spent: bool) -> GrantSpend {
    let within_approved = spend.approved && total <= spend.approved_micros.unwrap_or(0);
    GrantSpend { approved: spent || within_approved, approved_micros: None, ..spend.clone() }
}

fn approved_spend(spend: &GrantSpend) -> GrantSpend {
    GrantSpend { approved: true, ..spend.clone() }
}

impl Runtime {
    fn part_of_paid(&self, call: &Prepared) -> bool {
        call.checked_as.as_ref().is_some_and(|checked| self.0.registry.get(&checked.name).is_none_or(|tool| tool.spends.is_some()))
    }

    pub(crate) fn within_hold(&self, call: &Prepared, cost_known: bool, parent: Option<&Recorder>) -> Option<String> {
        if !cost_known || call.operation.is_none() || !self.part_of_paid(call) {
            return None;
        }
        parent.and_then(|parent| parent.spending().tally.clone()).map(|tally| tally.grant_id())
    }

    pub(crate) fn grant_tally(&self, call: &Prepared, spend: Option<&GrantSpend>, parent: Option<&Recorder>) -> Option<Tally> {
        let spend = spend?;
        self.0.permissions.spends()?;
        let outer = parent.and_then(|parent| parent.spending().tally.clone());
        if let Some(outer) = outer {
            if outer.grant_id() == spend.grant_id && (self.part_of_paid(call) || call.covered) {
                return Some(outer);
            }
        }
        Some(Tally::new(spend.clone(), if spend.approved { call.approval_id.clone() } else { None }))
    }

    pub(crate) async fn hold_on_grant(&self, call: &Prepared, scope: &Scope, tally: &Tally, own: Option<&HeldReservation>, shared: bool) -> Result<Option<GrantHold>, Error> {
        let guide = if shared || self.part_of_paid(call) || call.cost_later { None } else { call.cost_estimate.clone() };
        let up_to = if shared { call.cost_estimate.as_ref().map(|cost| tally.state().real + cost.amount_micros.max(0)) } else { None };
        let result = match own {
            Some(HeldReservation::Reserved { id, item, units, sub_account_id, .. }) => match self.wallet_price(call, item, *units, sub_account_id.as_deref()).await {
                Ok(cost) => self.count_on_grant(call, scope, tally, Add { cost, reservation: Some((id.clone(), sub_account_id.clone())), guide, up_to, ..Add::default() }).await,
                Err(error) => Err(error),
            },
            _ => self.count_on_grant(call, scope, tally, Add { guide, up_to, ..Add::default() }).await,
        };
        if let (Err(error), true) = (&result, shared) {
            if let Some(past) = past_of(scope, error) {
                past.before_handler.store(true, Ordering::SeqCst);
                *lock(&past.covers) = Some(RequestCovers { tool: call.tool.name.to_owned(), cost_estimate: call.cost_estimate.clone() });
            }
        }
        result
    }

    pub(crate) async fn wallet_price(&self, call: &Prepared, item: &str, units: f64, sub_account_id: Option<&str>) -> Result<Option<CostEstimate>, Error> {
        let Some(reservations) = self.0.seams.find::<dyn Reservations>() else { return Ok(None) };
        let tenant = call.tenant();
        let sub = sub_account_id.map(str::to_owned).or_else(|| tenant.sub_account_id.clone());
        let Some(price) = reservations.estimate(&tenant, sub.as_deref(), item, units).await else { return Ok(None) };
        Ok(price?.map(|price| CostEstimate { amount_micros: price.amount_micros, currency: price.currency, description: format!("{} {item} held in the Wallet", js_number(units)) }))
    }

    pub(crate) async fn count_on_grant(&self, call: &Prepared, scope: &Scope, tally: &Tally, add: Add) -> Result<Option<GrantHold>, Error> {
        let tool = call.tool.name;
        let Some(holds) = self.0.permissions.spends() else {
            return Err(Error::other(format!("{tool} holds on a Grant, but this runtime's permission check holds nothing")));
        };
        let tenant = call.tenant();
        let amount = add.cost.as_ref().map_or(0, |cost| cost.amount_micros).max(0);
        let (real, guide, want, more, spend) = {
            let state = tally.state();
            let real = state.real + amount;
            let guide = state.guide.max(add.guide.as_ref().map_or(0, |guide| guide.amount_micros));
            let want = real.max(state.held).max(guide).max(add.up_to.unwrap_or(0));
            (real, guide, want, want - state.held, spend_for(&state.spend, want, add.spent))
        };
        let counted = |state: &mut TallyState| {
            state.real = real;
            state.guide = guide;
            if add.cost.is_some() {
                match &add.reservation {
                    Some((id, sub)) => {
                        let before = state.share(id).map_or(0, |share| share.amount);
                        state.set_share(id, WalletShare { amount: before + amount, tenant: tenant.clone(), sub_account_id: sub.clone() });
                    }
                    None => state.moved += amount,
                }
            }
        };
        if more <= 0 {
            counted(&mut tally.state());
            return Ok(None);
        }
        let estimate = call.cost_estimate.as_ref();
        let currency = add
            .cost
            .as_ref()
            .map(|cost| cost.currency.clone())
            .or_else(|| add.guide.as_ref().map(|guide| guide.currency.clone()))
            .or_else(|| estimate.map(|cost| cost.currency.clone()))
            .unwrap_or_else(|| "USD".to_owned());
        let description = add
            .guide
            .as_ref()
            .map(|guide| guide.description.clone())
            .or_else(|| estimate.map(|cost| cost.description.clone()))
            .or_else(|| add.cost.as_ref().map(|cost| cost.description.clone()))
            .unwrap_or_else(|| format!("What {tool} holds or moves"));
        let key = format!("{tool}:{}", madops_base_core::ids::new_id());
        let held = holds.hold(&tenant, &spend, &key, &CostEstimate { amount_micros: more, currency: currency.clone(), description: description.clone() }, tool).await?;
        if let Err(left) = held {
            let had = tally.state().held;
            let past = PastHold::new(tally, &format!("This costs {}", micros(want, &currency)), &micros(left + had, &currency), CostEstimate { amount_micros: want, currency, description });
            return Err(thrown(scope, past));
        }
        let grant_id = {
            let mut state = tally.state();
            counted(&mut state);
            state.held = want;
            state.holds.push(OwnHold { key: key.clone(), amount: more, tenant: tenant.clone() });
            state.spend.grant_id.clone()
        };
        Ok(Some(GrantHold { grant_id, key, tenant, restore: None }))
    }

    pub(crate) async fn count_up_to(
        &self,
        call: &Prepared,
        scope: &Scope,
        tally: &Tally,
        hold: (String, Option<String>),
        up_to: CostEstimate,
        spent: bool,
        next: Option<CostEstimate>,
    ) -> Result<Vec<GrantHold>, Error> {
        let mut made = Vec::new();
        let mine = tally.state().share(&hold.0).map(|share| share.amount);
        if let Some(mine) = mine {
            if up_to.amount_micros > mine {
                let cost = CostEstimate { amount_micros: up_to.amount_micros - mine, ..up_to.clone() };
                if let Some(more) = self.count_on_grant(call, scope, tally, Add { cost: Some(cost), reservation: Some(hold.clone()), spent, ..Add::default() }).await? {
                    made.push(more);
                }
            }
            if spent {
                let mut state = tally.state();
                state.set_so_far(&hold.0, up_to.amount_micros);
                state.reported = true;
            } else if let Some(next) = next {
                let guide = CostEstimate { amount_micros: up_to.amount_micros + next.amount_micros, ..next };
                if let Some(next) = self.count_on_grant(call, scope, tally, Add { guide: Some(guide), ..Add::default() }).await? {
                    made.push(next);
                }
            }
            return Ok(made);
        }
        let tool = call.tool.name;
        let lacks = || Error::other(format!("{tool} counts a Wallet hold's work on a Grant, but this runtime's permission check cannot raise a hold"));
        let Some(holds) = self.0.permissions.spends() else { return Err(lacks()) };
        let tenant = call.tenant();
        let key = wallet_hold_key(&hold.0);
        let (reported, spend) = {
            let mut state = tally.state();
            let reported = state.reported;
            state.reported = true;
            let total = state.held.max(state.real + up_to.amount_micros);
            (reported, spend_for(&state.spend, total, spent))
        };
        let result = holds.hold_up_to(&tenant, &spend, &key, up_to.amount_micros, &up_to.currency, tool, None).await;
        let result = match result {
            Ok(Some(result)) => result,
            Ok(None) => {
                tally.state().reported = reported;
                return Err(lacks());
            }
            Err(error) => return Err(error),
        };
        let before = match result {
            Ok(before) => before,
            Err(left) => {
                let had = tally.state().held;
                let past = PastHold::new(
                    tally,
                    &format!("This work has come to {}", micros(up_to.amount_micros, &up_to.currency)),
                    &micros(left, &up_to.currency),
                    CostEstimate { amount_micros: had + up_to.amount_micros, currency: up_to.currency.clone(), description: up_to.description.clone() },
                );
                return Err(thrown(scope, past));
            }
        };
        if up_to.amount_micros > before.unwrap_or(0) {
            made.push(GrantHold { grant_id: tally.grant_id(), key, tenant, restore: before });
        }
        if let (false, Some(next)) = (spent, next) {
            if let Some(next) = self.count_on_grant(call, scope, tally, Add { guide: Some(next), ..Add::default() }).await? {
                made.push(next);
            }
        }
        Ok(made)
    }

    pub(crate) async fn settle_grants(&self, top: &Recorder, call: &Prepared) {
        if let Err(error) = self.settle_grants_now(top, call).await {
            self.report(&error.to_string(), call.tool.name);
        }
    }

    async fn settle_grants_now(&self, top: &Recorder, call: &Prepared) -> Result<(), Error> {
        let Some(holds) = self.0.permissions.spends() else { return Ok(()) };
        let Some(reservations) = self.0.seams.find::<dyn Reservations>() else { return Ok(()) };
        let tool = call.tool.name;
        let tenant = call.tenant();
        let tallies = top.spending().tallies.clone();
        let mut counted: Vec<(String, WalletShare)> = Vec::new();
        for tally in &tallies {
            for (id, one) in tally.state().wallet.iter() {
                match counted.iter_mut().find(|(had, _)| had == id) {
                    Some((_, share)) => *share = one.clone(),
                    None => counted.push((id.clone(), one.clone())),
                }
            }
        }
        let mut spent: Vec<(String, i64)> = Vec::new();
        let mut before = 0;
        let events = top.held().events.clone();
        for event in &events {
            if !matches!(event.type_.as_str(), USAGE_RECORDED | TOKEN_USAGE_RECORDED) {
                continue;
            }
            let Ok(usage) = usage_record().parse(&Value::Object(event.data.clone())) else { continue };
            if usage.get("ownAccount") == Some(&Value::Bool(true)) {
                continue;
            }
            let Some(id) = usage.get("reservationId").and_then(Value::as_str) else { continue };
            let share = counted.iter().find(|(had, _)| had == id).map(|(_, share)| share.clone());
            let (at, sub) = match &share {
                Some(share) => (share.tenant.clone(), share.sub_account_id.clone()),
                None => (
                    tenant.clone(),
                    match &event.sub_account {
                        Place::SubAccount(sub) => Some(sub.clone()),
                        _ => tenant.sub_account_id.clone(),
                    },
                ),
            };
            let item = usage.get("item").and_then(Value::as_str).unwrap_or_default();
            let quantity = usage.get("quantity").and_then(Value::as_f64).unwrap_or(0.0);
            let quantity_out = usage.get("quantityOut").and_then(Value::as_f64).unwrap_or(0.0);
            let cached = usage.get("quantityCached").and_then(Value::as_f64).unwrap_or(0.0).min(quantity);
            let Some(price) = reservations.cost(&at, sub.as_deref(), item, quantity - cached, quantity_out).await else { return Ok(()) };
            let Some(mut price) = price? else { continue };
            if cached > 0.0 {
                let Some(reads) = reservations.cost(&at, sub.as_deref(), &format!("{item}.cached"), cached, 0.0).await else { return Ok(()) };
                let Some(reads) = reads? else { continue };
                price.amount_micros += reads.amount_micros;
            }
            if share.is_some() {
                match spent.iter_mut().find(|(had, _)| had == id) {
                    Some((_, amount)) => *amount += price.amount_micros,
                    None => spent.push((id.to_owned(), price.amount_micros)),
                }
                continue;
            }
            let set = holds.settle_key(&tenant, Some(sub.as_deref()), &wallet_hold_key(id), price.amount_micros, Some(&price.currency)).await?.unwrap_or(0);
            if set == 0 {
                before += price.amount_micros;
            }
        }
        let Some(first) = tallies.first().cloned() else { return Ok(()) };
        let currency = call.cost_estimate.as_ref().map_or_else(|| "USD".to_owned(), |cost| cost.currency.clone());
        for tally in &tallies {
            let (real, open, target, spend, approval_id, held) = {
                let state = tally.state();
                let mut real = state.moved + if tally.same(&first) { before } else { 0 };
                let mut open: Vec<(String, i64, TenantContext, Option<String>)> = Vec::new();
                for (id, one) in &state.wallet {
                    let used = spent.iter().find(|(had, _)| had == id).map(|(_, amount)| *amount);
                    let counting = state.so_far.iter().find(|(had, _)| had == id).map_or(one.amount, |(_, amount)| *amount);
                    if used.is_none() {
                        open.push((id.clone(), counting, one.tenant.clone(), one.sub_account_id.clone()));
                    }
                    real += used.unwrap_or(counting);
                }
                let target = if state.reported { real } else { real.max(state.guide) };
                (real, open, target, state.spend.clone(), state.approval_id.clone(), state.held)
            };
            let own = target - open.iter().map(|one| one.1).sum::<i64>();
            if own > held {
                let key = format!("{tool}:{}", madops_base_core::ids::new_id());
                let cost = CostEstimate { amount_micros: own - held, currency: currency.clone(), description: "What its usage cost".to_owned() };
                let _ = holds.hold(&tenant, &approved_spend(&spend), &key, &cost, tool).await?;
                top.spending().grant_holds.push(GrantHold { grant_id: spend.grant_id.clone(), key: key.clone(), tenant: tenant.clone(), restore: None });
                tally.state().holds.push(OwnHold { key, amount: own - held, tenant: tenant.clone() });
            } else if own < held {
                let mut over = held - own;
                let mut index = tally.state().holds.len();
                while index > 0 && over > 0 {
                    index -= 1;
                    let one = tally.state().holds[index].clone();
                    let less = one.amount.min(over);
                    if holds.settle(&one.tenant, &spend.grant_id, &one.key, one.amount - less).await?.is_none() {
                        break;
                    }
                    tally.state().holds[index].amount -= less;
                    over -= less;
                }
            }
            for (id, amount, at, sub) in open {
                let approved_wallet = match &approval_id {
                    Some(approval) if spend.for_approval.as_ref() == Some(approval) => Some(ApprovedWallet { approval_id: approval.clone(), sub_account_id: sub.clone() }),
                    _ => None,
                };
                holds.hold_up_to(&at, &approved_spend(&spend), &wallet_hold_key(&id), amount, &currency, tool, approved_wallet.as_ref()).await?;
            }
            let mut state = tally.state();
            state.held = target;
            state.real = real;
        }
        Ok(())
    }

    pub(crate) async fn settle_raises(&self, top: &Recorder, call: &Prepared, db: Option<&Db>) {
        let (Some(holds), Some(db)) = (self.0.permissions.spends(), db) else { return };
        let kept = top.held().kept;
        let tallies = top.spending().tallies.clone();
        let mut counted: Vec<(String, String, i64)> = Vec::new();
        for tally in &tallies {
            let state = tally.state();
            let Some(approval_id) = state.approval_id.clone() else { continue };
            let grant_id = state.spend.grant_id.clone();
            let index = match counted.iter().position(|(grant, approval, _)| *grant == grant_id && *approval == approval_id) {
                Some(index) => index,
                None => {
                    counted.push((grant_id, approval_id, 0));
                    counted.len() - 1
                }
            };
            if !kept {
                counted[index].2 += state.held;
            }
        }
        let tenant = call.tenant();
        for (grant_id, approval_id, counted_micros) in counted {
            let settled = async {
                db.batch("SAVEPOINT grant_raise_settled").await?;
                holds.settle_raise(&tenant, db, &grant_id, &approval_id, counted_micros).await?;
                db.batch("RELEASE SAVEPOINT grant_raise_settled").await?;
                Ok::<(), Error>(())
            }
            .await;
            if let Err(error) = settled {
                let _ = db.batch("ROLLBACK TO SAVEPOINT grant_raise_settled").await;
                self.report(&error.to_string(), call.tool.name);
            }
        }
    }

    pub(crate) async fn release_grant_holds(&self, all: Vec<GrantHold>, tool: &str) {
        let Some(holds) = self.0.permissions.spends() else { return };
        for one in all {
            let released = match one.restore {
                Some(restore) => match holds.settle(&one.tenant, &one.grant_id, &one.key, restore).await {
                    Ok(Some(())) => Ok(()),
                    Ok(None) => holds.release(&one.tenant, &one.grant_id, &one.key).await,
                    Err(error) => Err(error),
                },
                None => holds.release(&one.tenant, &one.grant_id, &one.key).await,
            };
            if let Err(error) = released {
                self.report(&error.to_string(), tool);
            }
        }
    }

    pub(crate) async fn release_wallet_holds(&self, all: Vec<WalletHold>, tool: &str) {
        for one in all {
            let released = match self.0.seams.find::<dyn Reservations>() {
                None => Err(Error::other(format!("{tool} reserves Wallet money, but this runtime has no Wallet reservations"))),
                Some(reservations) => {
                    reservations.release(HoldRef { tenant: &one.tenant, sub_account_id: one.sub_account_id.as_deref(), key: &one.key, id: &one.id, item: &one.item }).await
                }
            };
            if let Err(error) = released {
                self.report(&error.to_string(), tool);
            }
        }
    }
}

const UNPRICED: &str = "unpriced";
const TOP_UP_LABEL: &str = "Top up the Wallet";
pub(crate) const WALLET_REFUSED_THEN: &str = "try again";

fn wallet_cause(reason: &str) -> &'static str {
    match reason {
        UNPRICED => "it has no price here yet (texts to that country are not priced)",
        "client_wallet_empty" => "the client's Wallet cannot cover it",
        "account_paused" => "paid sending is paused after a disputed top-up",
        "daily_cap" => "the Sub-account's daily spending cap is reached",
        "monthly_cap" => "the Sub-account's monthly spending cap is reached",
        _ => "the Wallet is empty",
    }
}

fn wallet_remedy(reason: &str, then: Option<&str>) -> String {
    let after = then.map_or_else(String::new, |then| format!(", then {then}"));
    match reason {
        UNPRICED => "It goes nowhere until a price for it is in force.".to_owned(),
        "client_wallet_empty" => format!("Top it up{after}."),
        "account_paused" => format!("Top up the Wallet to resume{after}."),
        "daily_cap" => "It resets at midnight, or the Account can raise it.".to_owned(),
        "monthly_cap" => "It resets on the 1st, or the Account can raise it.".to_owned(),
        _ => format!("Top up the Wallet{after}."),
    }
}

pub(crate) fn wallet_refused(reason: &str) -> String {
    let cause = wallet_cause(reason);
    let mut chars = cause.chars();
    let first: String = chars.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    format!("{first}{}. {}", chars.as_str(), wallet_remedy(reason, Some(WALLET_REFUSED_THEN)))
}

fn fix_page(sub_account_id: Option<&str>, path: &str) -> String {
    match sub_account_id {
        None => format!("/agency/{path}"),
        Some(id) => format!("/s/{id}/{path}"),
    }
}

pub(crate) fn refused_hold(reason: &str, item: &str, units: f64, sub_account_id: Option<String>) -> HeldReservation {
    HeldReservation::Refused { reason: reason.to_owned(), message: wallet_refused(reason), item: item.to_owned(), units, sub_account_id }
}

fn event_of(type_: &str, data: Value) -> BusinessEventInput {
    match data {
        Value::Object(data) => BusinessEventInput::new(type_, data),
        _ => BusinessEventInput::new(type_, serde_json::Map::new()),
    }
}

pub(crate) fn wallet_attention<'a>(holds: impl IntoIterator<Item = &'a HeldReservation>, account_id: &str) -> Vec<BusinessEventInput> {
    let mut told: Vec<&str> = Vec::new();
    let mut events = Vec::new();
    for hold in holds {
        let HeldReservation::Refused { reason, sub_account_id, .. } = hold else { continue };
        if told.contains(&reason.as_str()) {
            continue;
        }
        told.push(reason);
        if reason == "wallet_empty" || reason == "client_wallet_empty" {
            let client = reason == "client_wallet_empty";
            let about = if client { sub_account_id.clone().unwrap_or_else(|| account_id.to_owned()) } else { account_id.to_owned() };
            events.push(event_of(
                "needs-attention.raised",
                json!({
                    "kind": "wallet-empty",
                    "title": "The Wallet is empty",
                    "detail": "Paid texts, emails, calls and AI replies stop until it is topped up",
                    "about": { "kind": "wallet", "id": about },
                    "fix": {
                        "label": TOP_UP_LABEL,
                        "tool": if client { "wallet.client-topups.create" } else { "wallet.topups.create" },
                        "input": {},
                        "url": fix_page(if client { sub_account_id.as_deref() } else { None }, "wallet?topUp=1"),
                    },
                    "right": { "module": "billing", "action": "create" },
                }),
            ));
        } else if let (true, Some(sub)) = (reason == "daily_cap" || reason == "monthly_cap", sub_account_id) {
            let daily = reason == "daily_cap";
            events.push(event_of(
                "wallet.cap.reached",
                json!({
                    "subAccountId": sub,
                    "attention": {
                        "key": format!("wallet-cap:{sub}"),
                        "kind": "wallet-cap",
                        "title": format!("A Sub-account reached its {} spending cap", if daily { "daily" } else { "monthly" }),
                        "detail": if daily { "Paid texts, emails, calls and AI replies stop until midnight" } else { "Paid texts, emails, calls and AI replies stop until the 1st" },
                        "about": { "kind": "wallet-cap", "id": sub },
                        "fix": { "label": "Change the spending cap", "tool": "wallet.caps.update", "input": { "subAccountId": sub }, "url": fix_page(None, "wallet") },
                        "right": { "module": "billing", "action": "manage-settings" },
                        "forAccount": true,
                        "period": if daily { "day" } else { "month" },
                    },
                }),
            ));
        }
    }
    events
}

impl Runtime {
    pub(crate) fn reservations_of(&self, tool: &str) -> Result<Arc<dyn Reservations>, Error> {
        self.0.seams.find::<dyn Reservations>().ok_or_else(|| Error::other(format!("{tool} reserves Wallet money, but this runtime has no Wallet reservations")))
    }

    pub(crate) async fn reserve_for(&self, call: &Prepared, recorder: &Recorder) -> Result<Option<HeldReservation>, Error> {
        let Some(spends) = &call.tool.spends else { return Ok(None) };
        let Some(reserve) = &spends.reserve else { return Ok(None) };
        let Some(ask) = reserve(&call.input) else { return Ok(None) };
        let tenant = call.tenant();
        let sub = ask.sub_account_id.clone().or_else(|| tenant.sub_account_id.clone());
        let key = format!("{}:{}", call.tool.name, madops_base_core::ids::new_id());
        let reservations = self.reservations_of(call.tool.name)?;
        let result = reservations.reserve(ReserveAsk { tenant: &tenant, sub_account_id: sub.as_deref(), key: &key, item: &ask.item, units: ask.units, hold_days: ask.hold_days }).await?;
        match result {
            Reserved::Reserved { id } => Ok(Some(HeldReservation::Reserved { id, key, item: ask.item, units: ask.units, sub_account_id: sub })),
            Reserved::Refused { reason, .. } => {
                let hold = refused_hold(&reason, &ask.item, ask.units, sub);
                if spends.when_refused == Some(WhenRefused::Handler) {
                    return Ok(Some(hold));
                }
                let message = wallet_refused(&reason);
                recorder.spending().refused_here = Some(hold);
                Err(Error::Tool(ToolError::new(ErrorCode::QuotaExceeded, message)))
            }
        }
    }

    pub(crate) fn hand_on(&self, call: &Prepared, scope: &Scope, parent: Option<&Recorder>, account_id: &str, holds: Vec<HeldReservation>) {
        let unrecorded: Vec<HeldReservation> = holds.into_iter().filter(|hold| matches!(hold, HeldReservation::Refused { .. })).collect();
        if unrecorded.is_empty() {
            return;
        }
        if let Some(parent) = parent {
            parent.held().refused.extend(unrecorded);
            return;
        }
        if let Some(to) = &call.refused_to {
            to.held().refused.extend(unrecorded);
            return;
        }
        let events = wallet_attention(unrecorded.iter(), account_id);
        if events.is_empty() {
            return;
        }
        let at = call.tenant();
        let tool = call.tool.name;
        let write_at = at.clone();
        lock(&scope.kept).push(Kept {
            tenant: at,
            tool: tool.to_owned(),
            write: Box::new(move |db: Db| {
                async move {
                    let action = ActionInput {
                        action: WALLET_REFUSED_ACTION.to_owned(),
                        action_class: Some(ActionClass::Irreversible),
                        lines: Vec::new(),
                        events,
                        reason: Some(format!("The Wallet refused {tool}.")),
                        entry_id: None,
                        undo_of: None,
                        needs: Vec::new(),
                    };
                    append_action(&db, &write_at, &action, &AppendOptions { tenant_entered: true, continues: None }).await.map(|_| ())
                }
                .boxed()
            }),
        });
    }

    pub(crate) async fn attempted(&self, tool: &str, holds: Vec<WalletHold>) -> Result<(), Error> {
        for one in holds {
            self.reservations_of(tool)?.attempted(&one.tenant, one.sub_account_id.as_deref(), &one.key, &one.id).await?;
        }
        Ok(())
    }
}

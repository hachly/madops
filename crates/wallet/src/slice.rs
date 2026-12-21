// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::db::{Param, Row};
use madops_base::ids::{new_id, uuidv7};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::iso_ms;
use serde_json::{Value, json};

use crate::db::{Fail, LockKind, R, Tx, at, flag, int, m, nulls, opt, pm, text, with_tx};
use crate::ledger::{USD, code};
use crate::money::M;
use crate::prices::{PlanMargins, RebillTerm, billed_items, kind_of, token_items};
use crate::wallet::{Group, Limit, LineSpec, SubInfo, Wallet, rate_of, refusal_with, term_of_reservation};

#[derive(Clone, Debug)]
pub struct ReserveRequest {
    pub sub_account_id: String,
    pub op_id: String,
    pub item: String,
    pub units: M,
    pub use_floor: bool,
    pub hold_days: Option<f64>,
    pub account_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct UsageReport {
    pub sub_account_id: String,
    pub op_id: String,
    pub provider: String,
    pub provider_ref: Option<String>,
    pub reservation_id: Option<String>,
    pub direction: Option<String>,
    pub item: String,
    pub quantity: M,
    pub quantity_out: Option<M>,
    pub quantity_cached: M,
    pub happened_at: Option<i64>,
    pub service_location: Option<String>,
    pub jurisdiction: Option<String>,
    pub account_id: Option<String>,
}

#[derive(Clone, Debug)]
pub enum ReserveResult {
    Held { replay: bool, reservation_id: String, units: M, amount: M, sub_amount: M, refills: i64 },
    Refused { reason: &'static str, refills: i64 },
}

impl ReserveResult {
    fn with_refills(self, n: i64) -> Self {
        match self {
            Self::Held { replay, reservation_id, units, amount, sub_amount, .. } => Self::Held { replay, reservation_id, units, amount, sub_amount, refills: n },
            Self::Refused { reason, .. } => Self::Refused { reason, refills: n },
        }
    }
}

#[derive(Clone, Debug)]
pub struct Short {
    pub sub: bool,
    pub required: M,
    pub owed: Option<M>,
}

#[derive(Clone, Debug)]
pub enum SliceOp {
    Reserve(ReserveRequest),
    Settle(UsageReport),
    Charge(UsageReport),
}

#[derive(Clone, Debug)]
pub enum OpOut {
    Reserve(ReserveResult),
    Short(Short),
    Word(&'static str),
}

struct Open {
    id: String,
    op_id: String,
    state: String,
    item: String,
    price_version: i64,
    priced_at: i64,
    slice_amount: M,
    sub_amount: M,
    unit_slice: M,
    unit_sub: M,
    is_batch: bool,
    members_open: i64,
    term: Option<RebillTerm>,
}

fn open_of(r: &Row) -> Open {
    Open {
        id: text(r, "id"),
        op_id: text(r, "op_id"),
        state: text(r, "state"),
        item: text(r, "item"),
        price_version: int(r, "price_version"),
        priced_at: r.ms("priced_at").unwrap_or(0),
        slice_amount: m(r, "slice_amount"),
        sub_amount: m(r, "sub_amount"),
        unit_slice: m(r, "unit_slice"),
        unit_sub: m(r, "unit_sub"),
        is_batch: flag(r, "is_batch"),
        members_open: int(r, "members_open"),
        term: term_of_reservation(flag(r, "rebill"), r.i64("rebill_bps"), opt(r, "rebill_per_usd_n"), opt(r, "rebill_per_usd_d")),
    }
}

pub const OPEN: [&str; 2] = ["held", "unknown"];

fn is_open_state(state: &str) -> bool {
    OPEN.contains(&state)
}

pub fn routed_item(held: &str, used: &str) -> String {
    if used != held && token_items(held).is_none() && used.starts_with(&format!("{held}.")) { used.to_owned() } else { held.to_owned() }
}

pub fn arr<T: ToString>(items: &[T]) -> Param {
    Param::array(&items.iter().map(ToString::to_string).collect::<Vec<_>>())
}

struct UsageRow {
    op: usize,
    reservation_id: Option<String>,
    item: String,
    version: i64,
    outcome: &'static str,
    over: M,
}

struct DeferredRow {
    op: usize,
    lines: Vec<LineSpec>,
    amount: M,
}

#[derive(Default)]
struct ResUpdate {
    d_slice: M,
    d_sub: M,
    d_members: i64,
    state: Option<&'static str>,
}

enum After {
    Nothing,
    Charged { i: usize, row: usize, amount: M, outcome: &'static str, lines: Vec<LineSpec> },
    Settled { i: usize, outcome: &'static str },
    Over { op: usize, lines: Vec<LineSpec>, amount: M },
    Reserved { i: usize, id: String, slice: M, sub: M, floor: bool, term: Option<RebillTerm> },
}

struct Charge {
    ours: Vec<LineSpec>,
    theirs: Vec<LineSpec>,
    cost: Vec<LineSpec>,
    used_slice: M,
    used_sub: M,
}

struct Created {
    i: usize,
    id: String,
    slice: M,
    sub: M,
    term: Option<RebillTerm>,
}

impl Wallet {
    pub(crate) async fn slice_op(self: &Arc<Self>, info: &SubInfo, op: SliceOp) -> R<OpOut> {
        self.batcher.run(format!("{}/{}", info.account_id, info.sub_account_id), self.clone(), op).await
    }

    pub(crate) async fn apply_ops(&self, lane: &str, ops: Vec<SliceOp>) -> R<Vec<OpOut>> {
        let mut parts = lane.split('/');
        let account_id = parts.next().unwrap_or("").to_owned();
        let sub_account_id = parts.next().unwrap_or("").to_owned();
        let info = self.sub(&sub_account_id, Some(&account_id), None).await?;
        self.account(&info.account_id).await?;
        self.load_rate(&info).await?;
        let margins = self.margins_for(&info.account_id).await?;
        let (info_ref, ops_ref) = (&info, &ops);
        let (res, deferred) = with_tx(&self.pool, |tx: Tx| async move { self.apply_slice_ops(&tx, info_ref, ops_ref, margins).await }).await?;
        if deferred {
            let owed = self
                .pool
                .first(
                    "select coalesce(sum(slice_amount), 0)::text as t from wallet.deferred_charge where account_id = $1 and sub_account_id = $2 and applied_at is null",
                    &[Param::from(info.account_id.as_str()), Param::from(sub_account_id.as_str())],
                )
                .await?;
            let owed = owed.map_or(0, |r| m(&r, "t"));
            self.refill(&info.account_id, &sub_account_id, Some(owed), None).await?;
            self.apply_deferred(&sub_account_id, Some(&info.account_id)).await?;
            self.clear_arrears(None, Some((&info.account_id, &sub_account_id))).await?;
        }
        Ok(res)
    }

    fn charge_lines(&self, info: &SubInfo, u: &UsageReport, item: &str, version: i64, priced_at: i64, skip_slice: M, skip_sub: M, term: Option<&RebillTerm>, margins: Option<PlanMargins>, rate_missing: &mut IndexSet<String>) -> R<Charge> {
        let book = self.prices.now();
        let (a, sub) = (info.account_id.as_str(), info.sub_account_id.as_str());
        let (sl, hd, cw, ch) = (code::slice(a, sub), code::held(a, sub), code::cw(a, sub), code::cw_held(a, sub));
        let ledger = info.ledger.clone().unwrap_or_default();
        let mut ours = Vec::new();
        let mut theirs = Vec::new();
        let mut cost = Vec::new();
        let mut rem_slice = skip_slice;
        let mut rem_sub = skip_sub;
        let line = |ledger: &str, kind: &str, item: Option<&str>, debit: &str, credit: &str, amount: M| LineSpec {
            ledger: ledger.to_owned(),
            kind: kind.to_owned(),
            item: item.map(str::to_owned),
            debit: debit.to_owned(),
            credit: credit.to_owned(),
            amount,
            op_id: u.op_id.clone(),
        };
        let cached = u.quantity_cached.min(u.quantity);
        let mut lines = billed_items(item, u.quantity - cached, u.quantity_out.unwrap_or(0));
        if cached > 0 {
            lines.push((format!("{item}.cached"), cached));
        }
        for (b_item, b_units) in lines {
            let price = book.ours(&b_item, b_units, version, margins)?;
            let from_held = price.min(rem_slice);
            rem_slice -= from_held;
            if price - from_held > 0 {
                ours.push(line(USD, "charge", Some(&b_item), &sl, &code::usage(&b_item), price - from_held));
            }
            if from_held > 0 {
                ours.push(line(USD, "settle", Some(&b_item), &hd, &code::usage(&b_item), from_held));
            }
            let provider = book.provider(&b_item, version)?;
            let c = book.cost(&b_item, b_units, version)?;
            if c > 0 {
                cost.push(line(USD, "cost", None, &code::cost(&provider), &code::owed(&provider), c));
            }
            if let (Some(term), Some(_)) = (term, &info.sub_row) {
                let priced = book.their_price(a, term, &b_item, b_units, version, priced_at, margins)?;
                if priced.is_none() && matches!(term, RebillTerm::Markup { per_usd: Some(None), .. }) {
                    rate_missing.insert(u.op_id.clone());
                    continue;
                }
                let their_price = priced.unwrap_or(rem_sub);
                let from_sub_held = their_price.min(rem_sub);
                rem_sub -= from_sub_held;
                if their_price - from_sub_held > 0 {
                    theirs.push(line(&ledger, "charge", Some(&b_item), &cw, &code::rebill(a, &b_item), their_price - from_sub_held));
                }
                if from_sub_held > 0 {
                    theirs.push(line(&ledger, "settle", Some(&b_item), &ch, &code::rebill(a, &b_item), from_sub_held));
                }
            }
        }
        Ok(Charge { ours, theirs, cost, used_slice: skip_slice - rem_slice, used_sub: skip_sub - rem_sub })
    }

    fn short_of(&self, info: &SubInfo, failed_row: Option<&str>, slice_amount: M, use_floor: bool) -> Short {
        if failed_row.is_some() && failed_row == info.sub_row.as_deref() {
            return Short { sub: true, required: 0, owed: None };
        }
        let floor = if use_floor { self.floors.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&info.slice_row).copied().unwrap_or(0) } else { 0 };
        Short { sub: false, required: slice_amount + floor, owed: None }
    }

    async fn apply_slice_ops(&self, tx: &Tx, info: &SubInfo, ops: &[SliceOp], margins: Option<PlanMargins>) -> R<(Vec<OpOut>, bool)> {
        let a = info.account_id.as_str();
        let sub = info.sub_account_id.as_str();
        let now = self.now();
        let book = self.prices.now();
        let mut out: Vec<Option<OpOut>> = ops.iter().map(|_| None).collect();
        let mut deferred_out = false;
        let terms = self.rebill_terms(info, Some(tx)).await?;

        let mut touched: Vec<String> = Vec::new();
        for op in ops {
            if let SliceOp::Settle(u) = op {
                if let Some(rid) = u.reservation_id.as_ref().filter(|r| !r.is_empty()) {
                    if !touched.contains(rid) {
                        touched.push(rid.clone());
                    }
                }
            }
        }
        touched.sort_by(|x, y| madops_base::json::js_cmp(x, y));
        for id in &touched {
            tx.touch(LockKind::Operation, id)?;
        }
        let locked = if touched.is_empty() {
            Vec::new()
        } else {
            tx.q(
                "select id, op_id, state, item, price_version, priced_at, slice_amount::text, sub_amount::text, unit_slice::text, unit_sub::text,
                  is_batch, members_open, uses_floor, extensions, rebill, rebill_bps, rebill_per_usd_n::text, rebill_per_usd_d::text
             from wallet.reservation where id = any($1::uuid[]) and sub_account_id = $2 and account_id = $3 order by id for update",
                &[arr(&touched), Param::from(sub), Param::from(a)],
            )
            .await?
        };
        let resv: IndexMap<String, Open> = locked.iter().map(|r| (text(r, "id"), open_of(r))).collect();

        let reserve_ops: Vec<String> = ops.iter().filter_map(|o| if let SliceOp::Reserve(req) = o { Some(req.op_id.clone()) } else { None }).collect();
        let usages: Vec<(usize, &UsageReport)> = ops
            .iter()
            .enumerate()
            .filter_map(|(i, o)| match o {
                SliceOp::Settle(u) | SliceOp::Charge(u) => Some((i, u)),
                SliceOp::Reserve(_) => None,
            })
            .collect();
        let made_rows = if reserve_ops.is_empty() {
            Vec::new()
        } else {
            tx.q(
                "select id, op_id, units::text, slice_amount::text, sub_amount::text from wallet.reservation where sub_account_id = $1 and op_id = any($2::text[])",
                &[Param::from(sub), arr(&reserve_ops)],
            )
            .await?
        };
        let made: IndexMap<String, &Row> = made_rows.iter().map(|r| (text(r, "op_id"), r)).collect();
        let mut seen: HashSet<String> = HashSet::new();
        let has_ref = |u: &UsageReport| u.provider_ref.as_deref().is_some_and(|r| !r.is_empty());
        if !usages.is_empty() {
            let refs: Vec<&UsageReport> = usages.iter().map(|(_, u)| *u).filter(|u| has_ref(u)).collect();
            let dupes = tx
                .q(
                    "select op_id, provider, provider_ref from wallet.usage_event where sub_account_id = $1 and op_id = any($2::text[])
         union
         select u.op_id, u.provider, u.provider_ref from unnest($3::text[], $4::text[]) as t(p, r)
           join wallet.usage_event u on u.provider = t.p and u.provider_ref = t.r",
                    &[
                        Param::from(sub),
                        arr(&usages.iter().map(|(_, u)| u.op_id.clone()).collect::<Vec<_>>()),
                        arr(&refs.iter().map(|u| u.provider.clone()).collect::<Vec<_>>()),
                        nulls(&refs.iter().map(|u| u.provider_ref.clone()).collect::<Vec<_>>()),
                    ],
                )
                .await?;
            for d in &dupes {
                seen.insert(format!("op:{}", text(d, "op_id")));
                if let Some(r) = opt(d, "provider_ref").filter(|r| !r.is_empty()) {
                    seen.insert(format!("ref:{}:{}", text(d, "provider"), r));
                }
            }
        }
        let is_dup = |seen: &HashSet<String>, u: &UsageReport| seen.contains(&format!("op:{}", u.op_id)) || (has_ref(u) && seen.contains(&format!("ref:{}:{}", u.provider, u.provider_ref.as_deref().unwrap_or(""))));
        let mark_seen = |seen: &mut HashSet<String>, u: &UsageReport| {
            seen.insert(format!("op:{}", u.op_id));
            if has_ref(u) {
                seen.insert(format!("ref:{}:{}", u.provider, u.provider_ref.as_deref().unwrap_or("")));
            }
        };
        let member_ops: Vec<String> = usages.iter().filter(|(_, u)| u.reservation_id.as_deref().is_some_and(|r| !r.is_empty())).map(|(_, u)| u.op_id.clone()).collect();
        let permit_rows = if member_ops.is_empty() {
            Vec::new()
        } else {
            tx.q("select op_id, reservation_id, status from wallet.permit where sub_account_id = $1 and op_id = any($2::text[])", &[Param::from(sub), arr(&member_ops)]).await?
        };
        let permits: IndexMap<String, String> = permit_rows.iter().map(|p| (text(p, "op_id"), text(p, "status"))).collect();

        self.lock_sub(tx, info, false).await?;
        if usages.iter().any(|(_, u)| kind_of(&u.item) == Some("numbers")) {
            self.clear_arrears(Some(tx), Some((a, sub))).await?;
        }

        let (sl, hd, cw, ch) = (code::slice(a, sub), code::held(a, sub), code::cw(a, sub), code::cw_held(a, sub));
        let ledger = info.ledger.clone().unwrap_or_default();
        let mut groups: Vec<Group> = Vec::new();
        let mut after: Vec<After> = Vec::new();
        let holds = ops.iter().any(|o| matches!(o, SliceOp::Reserve(_)));
        let owed: M = if holds {
            let r = tx
                .one(
                    "select coalesce(sum(slice_amount), 0)::text as t from wallet.deferred_charge where account_id = $1 and sub_account_id = $2 and applied_at is null",
                    &[Param::from(a), Param::from(sub)],
                )
                .await?;
            m(&r, "t")
        } else {
            0
        };
        let short = |failed_row: Option<&str>, slice_amount: M, use_floor: bool| -> Short {
            let r = self.short_of(info, failed_row, slice_amount, use_floor);
            if !r.sub && owed > 0 { Short { sub: false, required: r.required + owed, owed: Some(owed) } } else { r }
        };

        let mut usage_rows: Vec<UsageRow> = Vec::new();
        let mut deferred_rows: Vec<DeferredRow> = Vec::new();
        let mut res_updates: IndexMap<String, ResUpdate> = IndexMap::new();
        let mut permit_updates: Vec<(String, &'static str, Option<String>)> = Vec::new();
        let mut spent: M = 0;
        let mut rate_missing: IndexSet<String> = IndexSet::new();
        let mut fee_rows: IndexSet<&'static str> = IndexSet::new();
        let fee_charged = |fee_rows: &mut IndexSet<&'static str>, item: &str, ours: &[LineSpec], theirs: &[LineSpec]| {
            if kind_of(item) != Some("numbers") {
                return;
            }
            if !ours.is_empty() {
                fee_rows.insert("slice");
            }
            if !theirs.is_empty() {
                fee_rows.insert("sub_wallet");
            }
        };
        let term_now = |item: &str| self.term_for(info, &terms, item);

        macro_rules! charge_after {
            ($i:expr, $u:expr, $item:expr, $version:expr, $priced_at:expr, $outcome:expr, $term:expr) => {{
                let u: &UsageReport = $u;
                let item: String = $item;
                let term: Option<RebillTerm> = $term;
                let c = self.charge_lines(info, u, &item, $version, $priced_at, 0, 0, term.as_ref(), margins, &mut rate_missing)?;
                fee_charged(&mut fee_rows, &item, &c.ours, &c.theirs);
                usage_rows.push(UsageRow { op: $i, reservation_id: u.reservation_id.clone().filter(|r| !r.is_empty()), item: item.clone(), version: $version, outcome: $outcome, over: 0 });
                let row = usage_rows.len() - 1;
                groups.push(Group { lines: c.cost, cause: "cost".into(), limit: Limit::None });
                after.push(After::Nothing);
                groups.push(Group { lines: c.theirs, cause: "charge".into(), limit: Limit::None });
                after.push(After::Nothing);
                let amount: M = c.ours.iter().map(|l| l.amount).sum();
                groups.push(Group { lines: c.ours.clone(), cause: "charge".into(), limit: Limit::Inbound });
                after.push(After::Charged { i: $i, row, amount, outcome: $outcome, lines: c.ours });
            }};
        }

        for (i, op) in ops.iter().enumerate() {
            let SliceOp::Settle(u) = op else { continue };
            if is_dup(&seen, u) {
                out[i] = Some(OpOut::Word("replay"));
                continue;
            }
            mark_seen(&mut seen, u);
            let rid = u.reservation_id.as_deref().filter(|r| !r.is_empty());
            let r = rid.and_then(|rid| resv.get(rid));
            let (x0_state, x0_members, x0_slice, x0_sub) = match rid.and_then(|rid| res_updates.get(rid)) {
                Some(x) => (x.state, x.d_members, x.d_slice, x.d_sub),
                None => (None, 0, 0, 0),
            };
            let permit_open = match permits.get(&u.op_id) {
                None => true,
                Some(status) => status == "queued" || status == "attempted",
            };
            let open = r.is_some_and(|r| is_open_state(&r.state) && x0_state.is_none() && permit_open && (!r.is_batch || r.members_open + x0_members > 0));
            let Some(r) = r.filter(|_| open) else {
                let when = u.happened_at.unwrap_or(now);
                let item = match r {
                    Some(r) => routed_item(&r.item, &u.item),
                    None => u.item.clone(),
                };
                let term = match r {
                    Some(r) => r.term.clone(),
                    None => term_now(&u.item),
                };
                charge_after!(i, u, item, book.version_at(when)?, when, "charged_late", term);
                continue;
            };
            let held = if r.is_batch { r.unit_slice } else { r.slice_amount + x0_slice };
            let sub_held = if r.is_batch { r.unit_sub } else { r.sub_amount + x0_sub };
            let used_item = routed_item(&r.item, &u.item);
            let priced = billed_items(&used_item, 1, 1).iter().all(|(b, _)| book.prices(b, r.price_version)) && (u.quantity_cached == 0 || book.prices(&format!("{used_item}.cached"), r.price_version));
            let used_version = if priced { r.price_version } else { book.version_at(u.happened_at.unwrap_or(now))? };
            let c = self.charge_lines(info, u, &used_item, used_version, r.priced_at, held, sub_held, r.term.as_ref(), margins, &mut rate_missing)?;
            let settle_ours: Vec<LineSpec> = c.ours.iter().filter(|l| l.kind == "settle").cloned().collect();
            let over_ours: Vec<LineSpec> = c.ours.iter().filter(|l| l.kind == "charge").cloned().collect();
            let settle_theirs: Vec<LineSpec> = c.theirs.iter().filter(|l| l.kind == "settle").cloned().collect();
            let over_theirs: Vec<LineSpec> = c.theirs.iter().filter(|l| l.kind == "charge").cloned().collect();
            let mut release = Vec::new();
            if held - c.used_slice > 0 {
                release.push(LineSpec { ledger: USD.into(), kind: "release".into(), item: Some(r.item.clone()), debit: hd.clone(), credit: sl.clone(), amount: held - c.used_slice, op_id: u.op_id.clone() });
            }
            if sub_held - c.used_sub > 0 {
                release.push(LineSpec { ledger: ledger.clone(), kind: "release".into(), item: Some(r.item.clone()), debit: ch.clone(), credit: cw.clone(), amount: sub_held - c.used_sub, op_id: u.op_id.clone() });
            }
            let x = res_updates.entry(r.id.clone()).or_default();
            x.d_slice -= held;
            x.d_sub -= sub_held;
            if r.is_batch {
                x.d_members -= 1;
                if r.members_open + x.d_members == 0 {
                    x.state = Some("settled");
                }
            } else {
                x.state = Some("settled");
                x.d_members -= r.members_open;
            }
            let over: M = over_ours.iter().map(|l| l.amount).sum();
            let outcome = if u.quantity + u.quantity_out.unwrap_or(0) > 0 { "settled" } else { "released" };
            usage_rows.push(UsageRow { op: i, reservation_id: Some(r.id.clone()), item: used_item.clone(), version: used_version, outcome, over });
            permit_updates.push((if r.is_batch { u.op_id.clone() } else { r.op_id.clone() }, if outcome == "settled" { "settled" } else { "released" }, u.provider_ref.clone()));
            let mut lines = settle_ours;
            lines.extend(settle_theirs);
            lines.extend(release);
            lines.extend(c.cost);
            groups.push(Group { lines, cause: "settle".into(), limit: Limit::None });
            after.push(After::Settled { i, outcome });
            fee_charged(&mut fee_rows, &r.item, &over_ours, &over_theirs);
            if !over_theirs.is_empty() {
                groups.push(Group { lines: over_theirs, cause: "charge".into(), limit: Limit::None });
                after.push(After::Nothing);
            }
            if over > 0 {
                groups.push(Group { lines: over_ours.clone(), cause: "charge".into(), limit: Limit::Inbound });
                after.push(After::Over { op: i, lines: over_ours, amount: over });
            }
        }

        for (i, op) in ops.iter().enumerate() {
            let SliceOp::Charge(u) = op else { continue };
            if is_dup(&seen, u) {
                out[i] = Some(OpOut::Word("replay"));
                continue;
            }
            mark_seen(&mut seen, u);
            let when = u.happened_at.unwrap_or(now);
            charge_after!(i, u, u.item.clone(), book.version_at(when)?, when, "charged", term_now(&u.item));
        }

        let version = book.version_at(now)?;
        let mut pending_ops: HashSet<String> = HashSet::new();
        for (i, op) in ops.iter().enumerate() {
            let SliceOp::Reserve(req) = op else { continue };
            if let Some(prior) = made.get(&req.op_id) {
                out[i] = Some(OpOut::Reserve(ReserveResult::Held {
                    replay: true,
                    reservation_id: text(prior, "id"),
                    units: m(prior, "units"),
                    amount: m(prior, "slice_amount"),
                    sub_amount: m(prior, "sub_amount"),
                    refills: 0,
                }));
                continue;
            }
            if !pending_ops.insert(req.op_id.clone()) {
                continue;
            }
            if !self.holdable(&req.item, now) {
                out[i] = Some(OpOut::Reserve(ReserveResult::Refused { reason: "unpriced", refills: 0 }));
                continue;
            }
            let term = term_now(&req.item);
            if matches!(term, Some(RebillTerm::Markup { per_usd: Some(None), .. })) {
                out[i] = Some(OpOut::Reserve(ReserveResult::Refused { reason: "unpriced", refills: 0 }));
                continue;
            }
            let (e_slice, e_sub) = book.estimate(a, &req.item, req.units, version, now, term.as_ref(), margins, self.cfg.ai)?;
            let id = uuidv7(now);
            let mut lines = vec![LineSpec { ledger: USD.into(), kind: "reserve".into(), item: Some(req.item.clone()), debit: sl.clone(), credit: hd.clone(), amount: e_slice, op_id: req.op_id.clone() }];
            if term.is_some() {
                lines.push(LineSpec { ledger: ledger.clone(), kind: "reserve".into(), item: Some(req.item.clone()), debit: cw.clone(), credit: ch.clone(), amount: e_sub, op_id: req.op_id.clone() });
            }
            let floor = req.use_floor;
            groups.push(Group { lines: lines.into_iter().filter(|l| l.amount > 0).collect(), cause: if floor { "reserve-floor".into() } else { "reserve".into() }, limit: Limit::Hold { use_floor: floor, owed } });
            after.push(After::Reserved { i, id, slice: e_slice, sub: e_sub, floor, term });
        }

        let results = self.apply_groups(tx, &groups).await?;
        let mut created: Vec<Created> = Vec::new();
        for (k, then) in after.into_iter().enumerate() {
            let Some(res) = results.get(k) else { continue };
            match then {
                After::Nothing => {}
                After::Charged { i, row, amount, outcome, lines } => {
                    if res.ok {
                        spent += amount;
                        out[i] = Some(OpOut::Word(outcome));
                    } else {
                        if let Some(r) = usage_rows.get_mut(row) {
                            r.outcome = "deferred";
                        }
                        deferred_rows.push(DeferredRow { op: i, lines, amount });
                        deferred_out = true;
                        out[i] = Some(OpOut::Word("deferred"));
                    }
                }
                After::Settled { i, outcome } => {
                    out[i] = Some(OpOut::Word(if outcome == "settled" { "settled" } else { "released" }));
                }
                After::Over { op, lines, amount } => {
                    if !res.ok {
                        deferred_rows.push(DeferredRow { op, lines, amount });
                        deferred_out = true;
                    }
                }
                After::Reserved { i, id, slice, sub, floor, term } => {
                    if !res.ok {
                        out[i] = Some(OpOut::Short(short(res.failed_row.as_deref(), slice, floor)));
                        continue;
                    }
                    spent += slice;
                    let SliceOp::Reserve(req) = &ops[i] else { continue };
                    out[i] = Some(OpOut::Reserve(ReserveResult::Held { replay: false, reservation_id: id.clone(), units: req.units, amount: slice, sub_amount: sub, refills: 0 }));
                    created.push(Created { i, id, slice, sub, term });
                }
            }
        }
        let lines: Vec<LineSpec> = groups.iter().enumerate().filter(|(k, _)| results.get(*k).is_some_and(|r| r.ok)).flat_map(|(_, g)| g.lines.clone()).collect();

        let deadline = now + self.cfg.deadline_ms;
        let req_of = |c: &Created| -> &ReserveRequest {
            match &ops[c.i] {
                SliceOp::Reserve(req) => req,
                _ => unreachable!(),
            }
        };
        let hold_until = |req: &ReserveRequest| -> i64 {
            match req.hold_days {
                None => now + self.cfg.longest_hold_ms,
                Some(days) => now + (days * 86_400_000.0).trunc() as i64,
            }
        };
        if !created.is_empty() {
            let ins = tx
                .q(
                    "insert into wallet.reservation (id, account_id, sub_account_id, op_id, rebill, rebill_bps, rebill_per_usd_n, rebill_per_usd_d, item, price_version, priced_at, units, slice_amount, sub_amount,
           unit_slice, unit_sub, is_batch, members_open, uses_floor, state, deadline, hold_until, created_at)
         select id, $1, $2, op, rb, bps, pn, pd, item, $3, $4, units, amt, subamt, amt, subamt, false, 1, fl, 'held', $5, hu, $4
           from unnest($6::uuid[], $7::text[], $8::text[], $9::bigint[], $10::bigint[], $11::bigint[], $12::boolean[], $13::boolean[], $14::int[], $15::timestamptz[], $16::bigint[], $17::bigint[])
             as t(id, op, item, units, amt, subamt, fl, rb, bps, hu, pn, pd)
         on conflict (sub_account_id, op_id) do nothing returning op_id",
                    &[
                        Param::from(a),
                        Param::from(sub),
                        Param::from(version),
                        at(now),
                        at(deadline),
                        arr(&created.iter().map(|c| c.id.clone()).collect::<Vec<_>>()),
                        arr(&created.iter().map(|c| req_of(c).op_id.clone()).collect::<Vec<_>>()),
                        arr(&created.iter().map(|c| req_of(c).item.clone()).collect::<Vec<_>>()),
                        arr(&created.iter().map(|c| req_of(c).units).collect::<Vec<_>>()),
                        arr(&created.iter().map(|c| c.slice).collect::<Vec<_>>()),
                        arr(&created.iter().map(|c| c.sub).collect::<Vec<_>>()),
                        arr(&created.iter().map(|c| req_of(c).use_floor).collect::<Vec<_>>()),
                        arr(&created.iter().map(|c| c.term.is_some()).collect::<Vec<_>>()),
                        nulls(
                            &created
                                .iter()
                                .map(|c| match &c.term {
                                    Some(RebillTerm::Markup { markup_bps, .. }) => Some(markup_bps.to_string()),
                                    _ => None,
                                })
                                .collect::<Vec<_>>(),
                        ),
                        arr(&created.iter().map(|c| iso_ms(hold_until(req_of(c)))).collect::<Vec<_>>()),
                        nulls(&created.iter().map(|c| rate_of(c.term.as_ref()).map(|r| r.n.to_string())).collect::<Vec<_>>()),
                        nulls(&created.iter().map(|c| rate_of(c.term.as_ref()).map(|r| r.d.to_string())).collect::<Vec<_>>()),
                    ],
                )
                .await?;
            if ins.len() != created.len() {
                return Err(Fail::Retry("a concurrent copy of a reservation won; retrying".into()));
            }
            tx.q(
                "insert into wallet.permit (id, reservation_id, account_id, sub_account_id, op_id, status, created_at)
         select pid, rid, $1, $2, op, 'queued', $3 from unnest($4::uuid[], $5::uuid[], $6::text[]) as t(pid, rid, op)",
                &[
                    Param::from(a),
                    Param::from(sub),
                    at(now),
                    arr(&created.iter().map(|_| new_id()).collect::<Vec<_>>()),
                    arr(&created.iter().map(|c| c.id.clone()).collect::<Vec<_>>()),
                    arr(&created.iter().map(|c| req_of(c).op_id.clone()).collect::<Vec<_>>()),
                ],
            )
            .await?;
        }
        for i in 0..ops.len() {
            let SliceOp::Reserve(req) = &ops[i] else { continue };
            if out[i].is_some() {
                continue;
            }
            let first = ops.iter().position(|o| matches!(o, SliceOp::Reserve(r) if r.op_id == req.op_id)).unwrap_or(i);
            out[i] = Some(match out[first].clone() {
                Some(OpOut::Reserve(ReserveResult::Held { replay: false, reservation_id, units, amount, sub_amount, refills })) => OpOut::Reserve(ReserveResult::Held { replay: true, reservation_id, units, amount, sub_amount, refills }),
                Some(other) => other,
                None => OpOut::Word("closed"),
            });
        }
        if !res_updates.is_empty() {
            let ru: Vec<(&String, &ResUpdate)> = res_updates.iter().collect();
            tx.q(
                "update wallet.reservation r
            set slice_amount = r.slice_amount + v.ds, sub_amount = r.sub_amount + v.dw, members_open = r.members_open + v.dm,
                state = coalesce(v.st, r.state), closed_at = case when v.st is not null then $1::timestamptz else r.closed_at end,
                extensions = coalesce(v.n, r.extensions), units = r.units + v.du
           from unnest($2::uuid[], $3::bigint[], $4::bigint[], $5::int[], $6::text[], $7::int[], $8::bigint[]) as v(id, ds, dw, dm, st, n, du)
          where r.id = v.id",
                &[
                    at(now),
                    arr(&ru.iter().map(|(id, _)| (*id).clone()).collect::<Vec<_>>()),
                    arr(&ru.iter().map(|(_, x)| x.d_slice).collect::<Vec<_>>()),
                    arr(&ru.iter().map(|(_, x)| x.d_sub).collect::<Vec<_>>()),
                    arr(&ru.iter().map(|(_, x)| x.d_members).collect::<Vec<_>>()),
                    nulls(&ru.iter().map(|(_, x)| x.state.map(str::to_owned)).collect::<Vec<_>>()),
                    nulls(&ru.iter().map(|_| None).collect::<Vec<_>>()),
                    arr(&ru.iter().map(|_| 0).collect::<Vec<_>>()),
                ],
            )
            .await?;
        }
        if !permit_updates.is_empty() {
            tx.q(
                "update wallet.permit p set status = v.st, provider_ref = coalesce(p.provider_ref, v.ref)
           from unnest($2::text[], $3::text[], $4::text[]) as v(op, st, ref)
          where p.sub_account_id = $1 and p.op_id = v.op",
                &[
                    Param::from(sub),
                    arr(&permit_updates.iter().map(|p| p.0.clone()).collect::<Vec<_>>()),
                    arr(&permit_updates.iter().map(|p| p.1).collect::<Vec<_>>()),
                    nulls(&permit_updates.iter().map(|p| p.2.clone()).collect::<Vec<_>>()),
                ],
            )
            .await?;
        }
        let usage_of = |row: &UsageRow| -> &UsageReport {
            match &ops[row.op] {
                SliceOp::Settle(u) | SliceOp::Charge(u) => u,
                SliceOp::Reserve(_) => unreachable!(),
            }
        };
        if !usage_rows.is_empty() {
            let ids: Vec<String> = usage_rows.iter().map(|_| new_id()).collect();
            let ins = tx
                .q(
                    "insert into wallet.usage_event (id, account_id, sub_account_id, op_id, provider, provider_ref, reservation_id, direction, item, price_version,
           quantity, quantity_out, outcome, over_estimate, service_location, jurisdiction, happened_at, created_at)
         select id, $1, $2, op, prov, ref, rid, dir, item, ver, q, qo, oc, ov, loc, jur, hap, $3
           from unnest($4::uuid[], $5::text[], $6::text[], $7::text[], $8::uuid[], $9::text[], $10::text[], $11::int[], $12::bigint[], $13::bigint[],
                       $14::text[], $15::bigint[], $16::text[], $17::text[], $18::timestamptz[])
             as t(id, op, prov, ref, rid, dir, item, ver, q, qo, oc, ov, loc, jur, hap)
         on conflict do nothing returning id",
                    &[
                        Param::from(a),
                        Param::from(sub),
                        at(now),
                        arr(&ids),
                        arr(&usage_rows.iter().map(|x| usage_of(x).op_id.clone()).collect::<Vec<_>>()),
                        arr(&usage_rows.iter().map(|x| usage_of(x).provider.clone()).collect::<Vec<_>>()),
                        nulls(&usage_rows.iter().map(|x| usage_of(x).provider_ref.clone()).collect::<Vec<_>>()),
                        nulls(&usage_rows.iter().map(|x| x.reservation_id.clone()).collect::<Vec<_>>()),
                        arr(&usage_rows.iter().map(|x| usage_of(x).direction.clone().unwrap_or_else(|| "outbound".into())).collect::<Vec<_>>()),
                        arr(&usage_rows.iter().map(|x| x.item.clone()).collect::<Vec<_>>()),
                        arr(&usage_rows.iter().map(|x| x.version).collect::<Vec<_>>()),
                        arr(&usage_rows.iter().map(|x| usage_of(x).quantity).collect::<Vec<_>>()),
                        arr(&usage_rows.iter().map(|x| usage_of(x).quantity_out.unwrap_or(0)).collect::<Vec<_>>()),
                        arr(&usage_rows.iter().map(|x| x.outcome).collect::<Vec<_>>()),
                        arr(&usage_rows.iter().map(|x| x.over).collect::<Vec<_>>()),
                        nulls(&usage_rows.iter().map(|x| usage_of(x).service_location.clone()).collect::<Vec<_>>()),
                        nulls(&usage_rows.iter().map(|x| usage_of(x).jurisdiction.clone()).collect::<Vec<_>>()),
                        arr(&usage_rows.iter().map(|x| iso_ms(usage_of(x).happened_at.unwrap_or(now))).collect::<Vec<_>>()),
                    ],
                )
                .await?;
            if ins.len() != usage_rows.len() {
                return Err(Fail::Retry("a concurrent copy of a usage event won; retrying".into()));
            }
            let by_op: IndexMap<String, String> = usage_rows.iter().zip(ids.iter()).map(|(x, id)| (usage_of(x).op_id.clone(), id.clone())).collect();
            for d in &deferred_rows {
                let u = match &ops[d.op] {
                    SliceOp::Settle(u) | SliceOp::Charge(u) => u,
                    SliceOp::Reserve(_) => continue,
                };
                let lines = Value::Array(d.lines.iter().map(|l| serde_json::to_value(l).unwrap_or(Value::Null)).collect());
                tx.q(
                    "insert into wallet.deferred_charge (usage_event_id, account_id, sub_account_id, slice_amount, lines, created_at) values ($1, $2, $3, $4, $5, $6)",
                    &[Param::from(by_op.get(&u.op_id).cloned()), Param::from(a), Param::from(sub), pm(d.amount), Param::from(madops_base::json::stringify(&lines)), at(now)],
                )
                .await?;
            }
            for x in &usage_rows {
                if x.over > 0 {
                    self.alert(Some(tx), "usage_over_estimate", Some(a), Some(sub), &[("op", usage_of(x).op_id.clone()), ("over", x.over.to_string())]).await?;
                }
            }
            for op in &rate_missing {
                self.alert(Some(tx), "rebill_rate_missing", Some(a), Some(sub), &[("op", op.clone()), ("currency", Wallet::currency_of(info).unwrap_or_default())]).await?;
            }
            if !fee_rows.is_empty() {
                self.mark_arrears(tx, a, sub, now, &fee_rows.iter().copied().collect::<Vec<_>>()).await?;
                deferred_out = true;
            }
        }
        self.write_lines(tx, a, sub, &lines).await?;
        if spent > 0 {
            tx.q(
                "update wallet.balance_row
            set spend_rate = (spend_rate * exp(-greatest(0, extract(epoch from ($2::timestamptz - coalesce(last_spend_at, $2::timestamptz)))) / 60.0))::bigint + $3,
                last_spend_at = greatest(coalesce(last_spend_at, $2::timestamptz), $2::timestamptz)
          where id = $1",
                &[Param::from(info.slice_row.as_str()), at(now), pm(spent)],
            )
            .await?;
        }
        Ok((out.into_iter().map(|r| r.unwrap_or(OpOut::Word("closed"))).collect(), deferred_out))
    }

    pub async fn reserve(self: &Arc<Self>, req: ReserveRequest) -> R<ReserveResult> {
        let info = self.prepared(&req.sub_account_id, req.account_id.as_deref()).await?;
        let mut refills = 0;
        let mut attempt = 0;
        loop {
            let r = self.slice_op(&info, SliceOp::Reserve(req.clone())).await?;
            let short = match r {
                OpOut::Reserve(result) => return Ok(result.with_refills(refills)),
                OpOut::Short(short) => short,
                OpOut::Word(word) => return Err(Fail::other(format!("unexpected reservation result {word}"))),
            };
            if short.sub {
                return Ok(ReserveResult::Refused { reason: "client_wallet_empty", refills });
            }
            if attempt >= 10 {
                return Ok(ReserveResult::Refused { reason: "wallet_empty", refills });
            }
            let moved = self.refill(&info.account_id, &req.sub_account_id, Some(short.required), None).await?;
            if moved.moved > 0 {
                refills += 1;
            } else if !moved.covered {
                return Ok(ReserveResult::Refused { reason: if moved.paused { "account_paused" } else { "wallet_empty" }, refills });
            }
            if short.owed.is_some() {
                self.apply_deferred(&req.sub_account_id, Some(&info.account_id)).await?;
            }
            attempt += 1;
        }
    }

    pub async fn settle(self: &Arc<Self>, u: UsageReport) -> R<&'static str> {
        let named = match u.reservation_id.as_deref().filter(|r| !r.is_empty()) {
            Some(rid) => self.reservation_account(&u.sub_account_id, rid).await?,
            None => None,
        };
        let info = self.prepared(&u.sub_account_id, named.as_deref().or(u.account_id.as_deref())).await?;
        match self.slice_op(&info, SliceOp::Settle(u)).await? {
            OpOut::Word(word @ ("settled" | "released" | "charged_late" | "deferred" | "replay")) => Ok(word),
            other => Err(Fail::other(format!("unexpected settlement result {}", out_json(&other)))),
        }
    }

    pub async fn charge(self: &Arc<Self>, mut u: UsageReport) -> R<&'static str> {
        let direction = u.direction.clone().unwrap_or_else(|| "inbound".into());
        if direction != "inbound" {
            return Err(refusal_with("reservation_required", format!("Only usage we did not start is charged without a reservation, not {direction} usage"), &[("op", u.op_id.clone())]));
        }
        let info = self.prepared(&u.sub_account_id, u.account_id.as_deref()).await?;
        u.direction = Some(direction);
        match self.slice_op(&info, SliceOp::Charge(u)).await? {
            OpOut::Word(word @ ("charged" | "deferred" | "replay")) => Ok(word),
            _ => Err(Fail::other("unexpected charge result")),
        }
    }
}

fn out_json(out: &OpOut) -> String {
    let value = match out {
        OpOut::Word(word) => json!(word),
        OpOut::Short(s) => {
            let mut v = json!({ "short": if s.sub { "sub" } else { "slice" }, "required": s.required.to_string() });
            if let Some(owed) = s.owed {
                v["owed"] = json!(owed.to_string());
            }
            v
        }
        OpOut::Reserve(ReserveResult::Held { replay, reservation_id, units, amount, sub_amount, refills }) => {
            json!({ "status": if *replay { "replay" } else { "reserved" }, "reservationId": reservation_id, "units": units.to_string(), "amount": amount.to_string(), "subAmount": sub_amount.to_string(), "refills": refills })
        }
        OpOut::Reserve(ReserveResult::Refused { reason, refills }) => json!({ "status": "refused", "reason": reason, "refills": refills }),
    };
    madops_base::json::stringify(&value)
}

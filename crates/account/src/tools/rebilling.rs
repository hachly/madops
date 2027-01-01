// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, NeedsPerson};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::{num, same_value};
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, KindHooks, Place, db_of, forbidden, invalid, json_object, kept, not_found, one, register_kind_hooks, require_account_plan_feature, rows, util::derived_id};
use madops_base::reservations::Reservations;
use madops_base::seams::declared::ai::ai_holds;
use madops_base::seams::declared::phone::PRICE_CALL_BLOCK_MINUTES;
use madops_base::seams::declared::wallet::{Amount, RebillAsk, UnitsAsk, UsagePricing};
use madops_base::shared::money::format as format_money;
use madops_base::tool::{ActionClass, GuidePrice, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use super::{parse_int, text};
use crate::plan_store::load_plan;
use crate::services::platform_of;
use crate::shapes::{REBILL_ITEMS, account_tool, currency, defaults, id, json_param, local_date, money, our_price, page_input, rebill_item, rebill_target};
use crate::store::{ClientOrder, load, require_account_scope};

pub const REBILLING_KIND: &str = "rebilling";
const MARGIN_USAGE: &str = "wallet.rebilling.usage";

fn default_target() -> Schema {
    z::union(vec![z::object([("clientPlanId", id())]), z::object([("brandId", id())])])
}

#[derive(Clone, Debug, PartialEq)]
pub struct SettingState {
    pub target_kind: String,
    pub target_id: String,
    pub item: String,
    pub rebill: bool,
    pub markup_bps: Option<i64>,
    pub currency: Option<String>,
}

impl SettingState {
    fn to_json(&self) -> Value {
        json!({
            "targetKind": self.target_kind,
            "targetId": self.target_id,
            "item": self.item,
            "rebill": self.rebill,
            "markupBps": self.markup_bps,
            "currency": self.currency,
        })
    }

    fn from_json(v: &Value) -> Self {
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        Self {
            target_kind: text("targetKind").unwrap_or_default(),
            target_id: text("targetId").unwrap_or_default(),
            item: text("item").unwrap_or_default(),
            rebill: v.get("rebill").and_then(Value::as_bool).unwrap_or(false),
            markup_bps: v.get("markupBps").and_then(Value::as_i64),
            currency: text("currency"),
        }
    }
}

pub fn target_of(target: &Value) -> (&'static str, String) {
    let field = |k: &str| target.get(k).and_then(Value::as_str).map(str::to_owned);
    if let Some(id) = field("subAccountId") {
        return ("sub-account", id);
    }
    if let Some(id) = field("clientPlanId") {
        return ("client-plan", id);
    }
    ("brand", field("brandId").unwrap_or_default())
}

fn target_out(kind: &str, id: &str) -> Value {
    match kind {
        "sub-account" => json!({ "subAccountId": id }),
        "client-plan" => json!({ "clientPlanId": id }),
        _ => json!({ "brandId": id }),
    }
}

async fn require_target(db: &Db, kind: &str, id: &str) -> Result<(), Error> {
    if kind == "sub-account" {
        load(db, id).await?;
    } else if kind == "client-plan" {
        load_plan(db, id, false).await?;
    } else if one(db, "SELECT 1 FROM brands WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(id)]).await?.is_none() {
        return Err(not_found().into());
    }
    Ok(())
}

struct Loaded {
    id: String,
    target_kind: String,
    target_id: String,
    item: String,
    rebill: Option<bool>,
    markup_bps: Option<i64>,
    currency: Option<String>,
    version: i64,
}

async fn load_setting(db: &Db, kind: &str, target_id: &str, item: &str, lock: bool) -> Result<Option<Loaded>, Error> {
    let row = one(
        db,
        &format!(
            "SELECT id, rebill, markup_bps, currency, version::text AS version FROM rebilling_settings
      WHERE account_id = tenancy.account_id() AND target_kind = $1 AND target_id = $2 AND item = $3 {}",
            if lock { "FOR UPDATE" } else { "" }
        ),
        &[Param::from(kind), Param::from(target_id), Param::from(item)],
    )
    .await?;
    Ok(row.map(|r| Loaded {
        id: r.string("id"),
        target_kind: kind.to_owned(),
        target_id: target_id.to_owned(),
        item: item.to_owned(),
        rebill: r.bool("rebill"),
        markup_bps: r.i64("markup_bps"),
        currency: r.str("currency"),
        version: r.i64("version").unwrap_or(0),
    }))
}

fn held(row: Option<&Loaded>) -> Option<SettingState> {
    let row = row?;
    Some(SettingState {
        target_kind: row.target_kind.clone(),
        target_id: row.target_id.clone(),
        item: row.item.clone(),
        rebill: row.rebill?,
        markup_bps: row.markup_bps,
        currency: row.currency.clone(),
    })
}

async fn write_setting(db: &Db, id: &str, s: &SettingState) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO rebilling_settings (account_id, id, target_kind, target_id, item, rebill, markup_bps, currency) VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6, $7)
     ON CONFLICT (account_id, id) DO UPDATE SET rebill = EXCLUDED.rebill, markup_bps = EXCLUDED.markup_bps, currency = EXCLUDED.currency, version = rebilling_settings.version + 1
     RETURNING version::text AS version",
        &[
            Param::from(id),
            Param::from(s.target_kind.as_str()),
            Param::from(s.target_id.as_str()),
            Param::from(s.item.as_str()),
            Param::from(s.rebill),
            Param::from(s.markup_bps),
            Param::from(s.currency.clone()),
        ],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

async fn clear_setting(db: &Db, id: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE rebilling_settings SET rebill = NULL, markup_bps = NULL, version = version + 1 WHERE account_id = tenancy.account_id() AND id = $1 RETURNING version::text AS version",
        &[Param::from(id)],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

pub struct RebillingUndo;

#[async_trait]
impl RecordUndoTarget for RebillingUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("rebilling".to_owned(), RoleAction::ManageSettings))
    }

    fn includes(&self) -> Vec<String> {
        vec![ACCOUNT_PLAN_LIMIT.to_owned()]
    }

    async fn after_undo(&self, ctx: &Ctx, _place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        ask_person(ctx, None)?;
        let ids: Vec<String> = items
            .iter()
            .filter(|i| i.was.as_ref().and_then(|w| w.get("rebill")) != Some(&Value::Bool(true)))
            .map(|i| i.record_id.clone())
            .collect();
        if !ids.is_empty()
            && one(db_of(ctx)?, "SELECT 1 FROM rebilling_settings WHERE account_id = tenancy.account_id() AND id = ANY($1::uuid[]) AND rebill", &[Param::array(&ids)])
                .await?
                .is_some()
        {
            require_account_plan_feature(ctx, "rebilling", "entryId").await?;
        }
        Ok(())
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM rebilling_settings WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            return Ok(Restored { version: clear_setting(db, id).await?, ..Restored::default() });
        }
        Ok(Restored { version: write_setting(db, id, &SettingState::from_json(state)).await?, ..Restored::default() })
    }
}

async fn require_rebillable(ctx: &Ctx) -> Result<(), Error> {
    let found = ctx.tools().call("payments.accounts.list", json!({})).await?;
    let accounts = match found {
        CallResult::Ok { data, .. } => data.get("accounts").and_then(Value::as_array).cloned().unwrap_or_default(),
        CallResult::Err(_) => Vec::new(),
    };
    let own: Vec<&Value> = accounts.iter().filter(|a| a.get("subAccountId").is_none_or(Value::is_null) && a.get("canTakePayments") == Some(&Value::Bool(true))).collect();
    if !own.iter().any(|a| a.get("lossesCarriedBy").and_then(Value::as_str) == Some("provider")) {
        return Err(invalid(
            "rebill",
            if own.is_empty() {
                "Rebilling needs a Payment account of the Account that can take payments; none is set. Connect one in Payments first."
            } else {
                "Rebilling needs a Payment account whose negative balances the provider carries; change the account's losses setting with the provider first."
            },
        )
        .into());
    }
    Ok(())
}

async fn choose_rebilling_currency(db: &Db, currency: &str) -> Result<(), Error> {
    db.query("INSERT INTO rebilling_currency (account_id, currency) VALUES (tenancy.account_id(), $1) ON CONFLICT (account_id) DO NOTHING", &[Param::from(currency)]).await?;
    let chosen = one(db, "SELECT currency FROM rebilling_currency WHERE account_id = tenancy.account_id()", &[]).await?;
    if let Some(chosen) = chosen.and_then(|c| c.str("currency")) {
        if chosen != currency {
            return Err(invalid(
                "currency",
                format!("This Account rebills in {chosen}, and its clients' Sub-account Wallets are kept in {chosen}: it cannot also rebill in {currency}."),
            )
            .into());
        }
    }
    Ok(())
}

pub struct RebillChange {
    pub target: Value,
    pub item: String,
    pub rebill: bool,
    pub markup_bps: Option<i64>,
    pub currency: Option<String>,
}

impl RebillChange {
    pub fn of(input: &Value) -> Self {
        Self {
            target: input.get("target").cloned().unwrap_or(Value::Null),
            item: text(input, "item").unwrap_or_default().to_owned(),
            rebill: input.get("rebill") == Some(&Value::Bool(true)),
            markup_bps: input.get("markupBps").and_then(Value::as_i64),
            currency: text(input, "currency").map(str::to_owned),
        }
    }
}

pub async fn set_rebilling(ctx: &Ctx, db: &Db, change: &RebillChange) -> Result<(bool, SettingState), Error> {
    let (kind, target_id) = target_of(&change.target);
    if change.rebill {
        let Some(markup) = change.markup_bps else { return Err(invalid("markupBps", "Give the markup in basis points: 20000 is twice our price.").into()) };
        if markup < 0 {
            return Err(invalid("markupBps", "The markup must be 0 basis points or more: 10000 is our price.").into());
        }
    }
    if change.currency.is_some() && kind != "sub-account" {
        return Err(invalid("currency", "Only a Sub-account target is charged in a currency of its own.").into());
    }
    let before = load_setting(db, kind, &target_id, &change.item, true).await?;
    let next = SettingState {
        target_kind: kind.to_owned(),
        target_id: target_id.clone(),
        item: change.item.clone(),
        rebill: change.rebill,
        markup_bps: if change.rebill { change.markup_bps } else { None },
        currency: change.currency.clone().or_else(|| before.as_ref().and_then(|b| b.currency.clone())),
    };
    let was = held(before.as_ref());
    if same_value(&was.as_ref().map_or(Value::Null, SettingState::to_json), &next.to_json()) {
        return Ok((false, next));
    }
    if change.rebill {
        require_account_plan_feature(ctx, "rebilling", "rebill").await?;
        require_rebillable(ctx).await?;
    }
    let id = before.as_ref().map(|b| b.id.clone()).unwrap_or_else(|| derived_id(&["rebilling", &ctx.tenant.account_id, kind, &target_id, &change.item]));
    let version = write_setting(db, &id, &next).await?;
    let here = ctx.tenant.sub_account_id.as_deref();
    let mut line = ChangeLine::new(
        REBILLING_KIND,
        &id,
        was.as_ref().map(|w| json_object(&w.to_json())),
        Some(json_object(&next.to_json())),
        before.as_ref().map(|b| b.version),
        version,
    );
    line.sub_account = LinePlace::of((kind == "sub-account" && (here.is_none() || here == Some(target_id.as_str()))).then(|| target_id.clone()));
    ctx.activity.change(line);
    if kind == "sub-account" {
        let currency = match &next.currency {
            Some(c) => c.clone(),
            None => load(db, &target_id).await?.currency.clone(),
        };
        if next.rebill {
            choose_rebilling_currency(db, &currency).await?;
        }
        let options = NestedCallOptions { sub_account_id: Some(target_id.clone()), key: Some(format!("{target_id}:{}", change.item)), ..NestedCallOptions::default() };
        ctx.tools()
            .call_with(
                "wallet.rebilling.apply",
                json!({ "currency": currency, "kinds": [{ "kind": change.item, "markupBps": if next.rebill { json!(next.markup_bps) } else { Value::Null } }] }),
                options,
            )
            .await?
            .into_result()?;
    }
    Ok((true, next))
}

fn shown_as(item: &str) -> &'static str {
    match item {
        "texts" => "sms.out",
        "calls" => "voice.out",
        "email" => "email.out",
        "ai" => "ai.image",
        "registrations" => "a2p.brand.low-volume",
        _ => "number.local.month",
    }
}

#[derive(Clone)]
pub struct OurPrice {
    guide: Option<GuidePrice>,
    got: Option<Vec<Option<f64>>>,
}

impl OurPrice {
    fn fallback(&self, item: &str) -> f64 {
        match &self.guide {
            None => our_price(item) as f64,
            Some(price) => price(shown_as(item), 1.0).map_or(our_price(item) as f64, |v| v as f64),
        }
    }

    fn of(&self, item: &str) -> f64 {
        let at = REBILL_ITEMS.iter().position(|i| *i == item);
        at.and_then(|i| self.got.as_ref().and_then(|g| g.get(i).copied().flatten())).unwrap_or_else(|| self.fallback(item))
    }
}

fn guide_of(ctx: &Ctx) -> Option<GuidePrice> {
    ctx.services.seams().find::<dyn Reservations>().and_then(|r| r.guide_price())
}

fn pricing_of(ctx: &Ctx) -> Option<Arc<dyn UsagePricing>> {
    ctx.services.seams().find::<dyn UsagePricing>()
}

async fn our_price_for(pricing: Option<&Arc<dyn UsagePricing>>, account_id: &str, guide: Option<GuidePrice>) -> OurPrice {
    let got = match pricing {
        None => None,
        Some(p) => p.ours(account_id, &REBILL_ITEMS.iter().map(|item| UnitsAsk { item: shown_as(item).to_owned(), units: 1.0 }).collect::<Vec<_>>()).await.ok(),
    };
    OurPrice { guide, got }
}

#[derive(Clone)]
struct Line {
    item: String,
    rebilled: bool,
    markup_bps: Option<i64>,
    price: Option<(f64, String)>,
    ours: f64,
    from: String,
}

impl Line {
    fn to_json(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("item".into(), json!(self.item));
        out.insert("rebilled".into(), json!(self.rebilled));
        out.insert("markupBps".into(), json!(self.markup_bps));
        out.insert("price".into(), self.price.as_ref().map_or(Value::Null, |(amount, currency)| json!({ "amountMicros": num(*amount), "currency": currency })));
        out.insert("ourPrice".into(), json!({ "amountMicros": num(self.ours), "currency": "USD" }));
        out.insert("from".into(), json!(self.from));
        out
    }
}

fn line_of(item: &str, setting: Option<&Row>, client_currency: &str, our: &OurPrice) -> Line {
    let rebilled = setting.and_then(|s| s.bool("rebill")).unwrap_or(false);
    let markup_bps = if rebilled { setting.and_then(|s| s.i64("markup_bps")) } else { None };
    let currency = setting.and_then(|s| s.str("currency")).unwrap_or_else(|| if client_currency.is_empty() { "USD".to_owned() } else { client_currency.to_owned() });
    let ours = our.of(item);
    Line {
        item: item.to_owned(),
        rebilled,
        markup_bps,
        price: match markup_bps {
            Some(bps) if rebilled => Some(((ours * bps as f64 / 10_000.0).ceil(), currency)),
            _ => None,
        },
        ours,
        from: setting.and_then(|s| s.str("source")).unwrap_or_else(|| "none".to_owned()),
    }
}

async fn wallet_priced(db: &Db, pricing: Option<&Arc<dyn UsagePricing>>, account_id: &str, lines: Vec<Line>) -> Result<Vec<Line>, Error> {
    let asked: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.price.is_some() && l.markup_bps.is_some()).map(|(i, _)| i).collect();
    if asked.is_empty() {
        return Ok(lines);
    }
    let chosen = one(db, "SELECT currency FROM rebilling_currency WHERE account_id = tenancy.account_id()", &[]).await?.and_then(|r| r.str("currency"));
    let currency_of = |l: &Line| chosen.clone().or_else(|| l.price.as_ref().map(|(_, c)| c.clone())).unwrap_or_else(|| "USD".to_owned());
    let got = match pricing {
        None => None,
        Some(p) => {
            let asks: Vec<RebillAsk> = asked
                .iter()
                .map(|i| {
                    let l = &lines[*i];
                    RebillAsk { item: shown_as(&l.item).to_owned(), units: 1.0, markup_bps: l.markup_bps.unwrap_or(0) as f64, currency: currency_of(l) }
                })
                .collect();
            p.rebilled(account_id, &asks).await.ok()
        }
    };
    Ok(lines
        .iter()
        .enumerate()
        .map(|(n, l)| {
            let Some(i) = asked.iter().position(|a| *a == n) else { return l.clone() };
            let Some((amount, _)) = &l.price else { return l.clone() };
            let currency = currency_of(l);
            let amount = got.as_ref().and_then(|g| g.get(i).copied().flatten()).or_else(|| (currency == "USD").then_some(*amount));
            Line { price: amount.map(|a| (a, currency)), ..l.clone() }
        })
        .collect())
}

pub async fn price_list(ctx: &Ctx, db: &Db, sub_account_id: &str) -> Result<Value, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let pricing = pricing_of(ctx);
    let client = load(db, sub_account_id).await?;
    let our = our_price_for(pricing.as_ref(), &account_id, guide_of(ctx)).await;
    let terms = rows(db, "SELECT item, rebill, markup_bps, currency, source FROM public.rebilling_terms(tenancy.account_id(), $1)", &[Param::from(client.id.as_str())]).await?;
    let mut won: HashMap<String, &Row> = HashMap::new();
    for t in &terms {
        won.insert(t.string("item"), t);
    }
    let lines = REBILL_ITEMS.iter().map(|item| line_of(item, won.get(*item).copied(), &client.currency, &our)).collect();
    let lines = wallet_priced(db, pricing.as_ref(), &account_id, lines).await?;
    let currency = one(
        db,
        "SELECT currency FROM rebilling_settings WHERE account_id = tenancy.account_id() AND target_kind = 'sub-account' AND target_id = $1 AND currency IS NOT NULL LIMIT 1",
        &[Param::from(sub_account_id)],
    )
    .await?
    .and_then(|r| r.str("currency"));
    Ok(json!({ "subAccountId": sub_account_id, "currency": currency, "lines": lines.iter().map(|l| Value::Object(l.to_json())).collect::<Vec<_>>() }))
}

fn line_schema() -> Schema {
    z::object([
        ("item", rebill_item()),
        ("rebilled", z::boolean()),
        ("markupBps", z::number().int().nullable()),
        ("price", money().nullable()),
        ("ourPrice", money()),
        ("from", z::enumeration(&["sub-account", "client-plan", "brand", "none"])),
    ])
}

fn permission(action: RoleAction) -> Permission {
    Permission { module: "rebilling", action }
}

pub async fn rebilled_clients(db: &Db, item: &str) -> Result<IndexMap<String, String>, Error> {
    let found = rows(
        db,
        "SELECT s.id, s.name FROM sub_accounts s CROSS JOIN LATERAL public.rebilling_terms(s.account_id, s.id) t
          WHERE s.account_id = tenancy.account_id() AND s.deleted_at IS NULL AND t.item = $1 AND t.rebill ORDER BY s.name, s.id",
        &[Param::from(item)],
    )
    .await?;
    Ok(found.iter().map(|r| (r.string("id"), r.string("name"))).collect())
}

async fn newly_rebilled(ctx: &Ctx, db: &Db, change: &RebillChange) -> Result<IndexMap<String, Option<String>>, Error> {
    let Some(platform) = platform_of(ctx).filter(|_| change.rebill) else { return Ok(IndexMap::new()) };
    let (kind, id) = target_of(&change.target);
    let params = [Param::from(ctx.tenant.account_id.as_str()), Param::from(change.item.as_str()), Param::from(kind), Param::from(id)];
    let found = platform
        .database
        .system(|whole| async move {
            rows(
                &whole,
                "SELECT s.id FROM sub_accounts s
                   LEFT JOIN LATERAL (SELECT r.rebill, r.source FROM public.rebilling_terms(s.account_id, s.id) r WHERE r.item = $2) t ON true
                  WHERE s.account_id = $1 AND s.deleted_at IS NULL AND t.rebill IS NOT TRUE
                    AND CASE $3::text WHEN 'sub-account' THEN s.id = $4::uuid
                        WHEN 'client-plan' THEN t.source IS DISTINCT FROM 'sub-account' AND $4::uuid = public.running_client_plan(s.account_id, s.id)
                        ELSE coalesce(t.source, 'brand') = 'brand' AND s.brand_id = $4::uuid END
                  ORDER BY s.name, s.id",
                &params,
            )
            .await
        })
        .await?;
    let ids: Vec<String> = found.iter().map(|r| r.string("id")).collect();
    let seen = crate::store::find_clients(db, &ids).await?;
    let reach = ctx.visibility.sub_accounts.as_ref();
    let name = |id: &String| seen.get(id).filter(|_| reach.is_none_or(|r| r.contains(id))).map(|c| c.name.clone());
    Ok(ids.iter().map(|id| (id.clone(), name(id))).collect())
}

async fn first_holds(ctx: &Ctx, item: &str, sub_account_id: &str) -> Result<Vec<UnitsAsk>, Error> {
    if item == "ai" && let Some(ai) = ai_holds(&ctx.services.seams()) {
        return ai.first(ctx, &ctx.tenant.account_id, sub_account_id).await;
    }
    Ok(vec![UnitsAsk { item: shown_as(item).to_owned(), units: if item == "calls" { PRICE_CALL_BLOCK_MINUTES as f64 } else { 1.0 } }])
}

pub async fn rebilling_stops(ctx: &Ctx, item: &str, markup_bps: Option<i64>, clients: &IndexMap<String, Option<String>>) -> Result<Option<String>, Error> {
    let Some(pricing) = pricing_of(ctx).filter(|_| !clients.is_empty()) else { return Ok(None) };
    let account_id = &ctx.tenant.account_id;
    let wallets = pricing.client_wallets(account_id, &clients.keys().cloned().collect::<Vec<_>>()).await?;
    let mut short: Vec<(Option<&str>, Option<&Amount>, bool)> = Vec::new();
    for (id, name) in clients {
        let wallet = wallets.iter().find(|w| w.sub_account_id == *id);
        if wallet.is_some_and(|w| w.refills) {
            continue;
        }
        let currency = wallet.or(wallets.first()).map_or("USD", |w| w.available.currency.as_str());
        let holds = first_holds(ctx, item, id).await?;
        let asks: Vec<RebillAsk> = holds.iter().map(|h| RebillAsk { item: h.item.clone(), units: h.units, markup_bps: markup_bps.unwrap_or(10_000) as f64, currency: currency.to_owned() }).collect();
        let prices = pricing.rebilled(account_id, &asks).await?;
        let left = wallet.map_or(0, |w| w.available.amount_micros) as f64;
        let unpaid: Vec<&UnitsAsk> = holds.iter().zip(prices).filter(|(_, price)| left < price.unwrap_or(1.0)).map(|(h, _)| h).collect();
        if !unpaid.is_empty() {
            short.push((name.as_deref(), wallet.map(|w| &w.available).filter(|a| a.amount_micros > 0), unpaid.iter().all(|h| h.item.starts_with("ai.voice"))));
        }
    }
    let what = match item {
        "texts" => "texts",
        "calls" => "calls",
        "email" => "emails",
        "ai" if short.iter().all(|(_, _, voice)| *voice) => "AI phone calls",
        "ai" => "AI",
        "registrations" => "texting registrations",
        _ => "phone numbers, with their texts and calls,",
    };
    let named: Vec<&str> = short.iter().filter_map(|(name, _, _)| *name).take(2).collect();
    let more = short.len() - named.len();
    let who = match (named.as_slice(), more) {
        ([], 0) => return Ok(None),
        ([], 1) => return Ok(Some(format!("1 Sub-account you can't open has too little in its Wallet, so its {what} will stop until money is added."))),
        ([], _) => return Ok(Some(format!("{more} Sub-accounts you can't open have too little in their Wallets, so their {what} will stop until money is added."))),
        ([name], 0) => {
            let state = short[0].1.map_or("is empty".to_owned(), |left| format!("has only {}", format_money(left.amount_micros, &left.currency)));
            return Ok(Some(format!("{name}'s Wallet {state}, so its {what} will stop until money is added.")));
        }
        ([first, second], 0) => format!("{first} and {second}"),
        (names, _) => format!("{} and {more} more", names.join(", ")),
    };
    Ok(Some(format!("The Wallets of {who} can't pay, so their {what} will stop until money is added.")))
}

const NEEDS_PERSON: &str = "Rebilling changes what clients pay for, so a person must approve it.";

pub fn ask_person(ctx: &Ctx, stops: Option<&str>) -> Result<(), Error> {
    if ctx.not_by_a_person() && !ctx.approved {
        let message = [Some(NEEDS_PERSON), stops].into_iter().flatten().collect::<Vec<_>>().join(" ");
        return Err(NeedsPerson { kind: SensitiveKind::KeysPermissionsPayments, message, count: None, cost: None, later: false }.into());
    }
    Ok(())
}

fn ask_first(ctx: &Ctx, input: &Value, stops: Option<&str>) -> Result<(), Error> {
    ask_person(ctx, stops)?;
    match stops.filter(|_| !ctx.not_by_a_person() && input.get("askFirst") == Some(&Value::Bool(true))) {
        Some(stops) => Err(invalid("askFirst", stops).into()),
        None => Ok(()),
    }
}

async fn change_stops(ctx: &Ctx, db: &Db, change: &RebillChange) -> Result<Option<String>, Error> {
    rebilling_stops(ctx, &change.item, change.markup_bps, &newly_rebilled(ctx, db, change).await?).await
}

pub fn stops_field() -> Schema {
    z::string().nullable().describe("What stops at once because a Wallet can't pay for it, in one sentence: tell the person. null when nothing does.")
}

fn ask_first_field() -> Schema {
    z::boolean().optional().describe("true: when a Sub-account this turns on has too little in its Wallet to pay, nothing changes and the refusal says what would stop. Ask the person, then send it again without askFirst.")
}

async fn set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let change = RebillChange::of(&input);
    let (kind, id) = target_of(&change.target);
    require_target(db, kind, &id).await?;
    let (changed, state) = set_rebilling(&ctx, db, &change).await?;
    let stops = change_stops(&ctx, db, &change).await?;
    if changed {
        ask_first(&ctx, &input, stops.as_deref())?;
    }
    let out = json!({
        "target": target_out(&state.target_kind, &state.target_id),
        "item": state.item,
        "rebill": state.rebill,
        "markupBps": state.markup_bps,
        "currency": state.currency,
        "stops": stops,
    });
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn set_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let change = RebillChange::of(&input);
    let (kind, id) = target_of(&change.target);
    require_target(db, kind, &id).await?;
    Ok(json!({ "stops": change_stops(&ctx, db, &change).await? }))
}

fn set_preview_tool() -> Tool {
    account_tool(Tool {
        name: "rebilling.set.preview",
        for_agencies: true,
        title: "Preview a rebilling setting",
        description: "Says what the same rebilling.set would stop at once because a client's Wallet can't pay for it; nothing changes. Sub-accounts out of the caller's reach are counted, never named.",
        input: z::object([
            ("target", json_param(rebill_target())),
            ("item", rebill_item()),
            ("rebill", z::query_boolean()),
            ("markupBps", z::coerce_number().int().optional()),
            ("currency", currency().optional()),
            ("askFirst", z::query_boolean().optional()),
        ]),
        output: z::object([("stops", stops_field())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::ManageSettings),
        examples: vec![json!({ "target": { "subAccountId": EXAMPLE_ID }, "item": "texts", "rebill": true, "markupBps": 20000 })],
        handler: handler(set_preview),
        ..defaults()
    })
}

fn set_tool() -> Tool {
    account_tool(Tool {
        name: "rebilling.set",
        for_agencies: true,
        title: "Set rebilling for a Sub-account, Client plan or Brand",
        description: "Whether a kind of usage (texts, calls, email, AI, phone numbers, texting registrations) is passed on to clients, and at what markup over our price, in basis points (20000 is twice our price; below 10000 the Account pays the difference, and 0 charges the client nothing). Registrations are the carriers' fees for a business and its texting campaigns: with no setting of their own they are charged at cost wherever numbers are rebilled. Set for a Sub-account, a Client plan or a Brand; the most specific wins. A Sub-account target may name the currency its Wallet is charged in. Rebilling needs the Account's Payment account to let the provider carry its negative balances, and a Plan with rebilling (not Free: turning it on there is refused, naming the Plan that has it; turning it off never is). From then on the Sub-account's own Wallet pays, so a client whose Wallet can't pay has that usage stop at once until money is added (rebilling.set.preview says which and what). stops in the answer says what did.",
        input: z::object([
            ("target", rebill_target()),
            ("item", rebill_item()),
            ("rebill", z::boolean()),
            ("markupBps", z::number().int().optional()),
            ("currency", currency().optional()),
            ("askFirst", ask_first_field()),
        ]),
        output: z::object([
            ("target", rebill_target()),
            ("item", rebill_item()),
            ("rebill", z::boolean()),
            ("markupBps", z::number().int().nullable()),
            ("currency", currency().nullable()),
            ("stops", stops_field()),
        ]),
        tables: vec!["rebilling_settings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Set the earlier rebilling again instead, or clear it where nothing was set."),
        sensitive: Some(Sensitivity { agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments) }),
        permission: permission(RoleAction::ManageSettings),
        includes: vec![ACCOUNT_PLAN_LIMIT],
        examples: vec![json!({ "target": { "subAccountId": EXAMPLE_ID }, "item": "texts", "rebill": false })],
        handler: handler(set),
        ..defaults()
    })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    price_list(&ctx, db_of(&ctx)?, text(&input, "subAccountId").unwrap_or_default()).await
}

fn get_tool() -> Tool {
    account_tool(Tool {
        name: "rebilling.get",
        for_agencies: true,
        title: "Read a Sub-account's price list",
        description: "One Sub-account's price list as the Account sees it: per kind of usage, whether it is rebilled, at what markup and price, our price, and which setting won.",
        input: z::object([("subAccountId", id())]),
        output: z::object([("subAccountId", id()), ("currency", currency().nullable()), ("lines", z::array(line_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "subAccountId": EXAMPLE_ID })],
        handler: handler(get),
        ..defaults()
    })
}

async fn clear(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account_scope(&ctx, Some("Which setting a client's rebilling follows is the Account's to choose"))?;
    let db = db_of(&ctx)?;
    let item = text(&input, "item").unwrap_or_default().to_owned();
    let target = match (text(&input, "subAccountId"), input.get("target")) {
        (Some(id), None) => target_out("sub-account", id),
        (None, Some(target)) => target.clone(),
        _ => return Err(invalid("target", "Name one: subAccountId, or a Client plan or Brand as target.").into()),
    };
    let (kind, id) = target_of(&target);
    require_target(db, kind, &id).await?;
    let before = load_setting(db, kind, &id, &item, true).await?;
    let was = held(before.as_ref());
    let answer = async |stops: Option<String>| -> Result<Value, Error> {
        if kind != "sub-account" {
            return Ok(json!({ "target": target, "stops": stops }));
        }
        let list = price_list(&ctx, db, &id).await?;
        let line = list.get("lines").and_then(Value::as_array).and_then(|lines| lines.iter().find(|l| l.get("item").and_then(Value::as_str) == Some(item.as_str())).cloned());
        let Some(line) = line else { return Err(not_found().into()) };
        Ok(json!({ "subAccountId": id, "line": line, "stops": stops }))
    };
    let (Some(before), Some(was)) = (before.as_ref(), was) else { return Ok(kept(&ctx, answer(None).await?)) };
    let version = clear_setting(db, &before.id).await?;
    let mut line = ChangeLine::new(REBILLING_KIND, &before.id, Some(json_object(&was.to_json())), None, Some(before.version), version);
    line.sub_account = LinePlace::of((kind == "sub-account").then(|| id.clone()));
    ctx.activity.change(line);
    let stops = if was.rebill { None } else { clear_stops(&ctx, db, &target, &item).await? };
    ask_first(&ctx, &input, stops.as_deref())?;
    answer(stops).await
}

async fn clear_stops(ctx: &Ctx, db: &Db, target: &Value, item: &str) -> Result<Option<String>, Error> {
    let asked = RebillChange { target: target.clone(), item: item.to_owned(), rebill: true, markup_bps: None, currency: None };
    let mut clients = newly_rebilled(ctx, db, &asked).await?;
    let ids: Vec<String> = clients.keys().cloned().collect();
    let now = rows(
        db,
        "SELECT c.id, t.markup_bps FROM unnest($1::uuid[]) c(id) CROSS JOIN LATERAL public.rebilling_terms(tenancy.account_id(), c.id) t WHERE t.item = $2 AND t.rebill",
        &[Param::array(&ids), Param::from(item)],
    )
    .await?;
    let rebilled: Vec<String> = now.iter().map(|r| r.string("id")).collect();
    clients.retain(|id, _| rebilled.contains(id));
    rebilling_stops(ctx, item, now.first().and_then(|r| r.i64("markup_bps")), &clients).await
}

fn clear_tool() -> Tool {
    account_tool(Tool {
        name: "rebilling.clear",
        for_agencies: true,
        title: "Clear a rebilling setting",
        description: "Removes the setting a Sub-account, a Client plan or a Brand holds for a kind of usage, as if it had never been set: its clients follow the next one from their next usage on, the Client plan's after the Sub-account's own, then the Brand's. Name subAccountId, or a Client plan or Brand as target. For a Sub-account it answers that kind's line as it now stands, with the setting it follows, and the currency its Sub-account Wallet is charged in stays. When that turns rebilling on and a Wallet can't pay, that usage stops at once until money is added: askFirst answers so before anything changes. To set it again, use rebilling.set.",
        input: z::object([("subAccountId", id().optional()), ("target", default_target().optional()), ("item", rebill_item()), ("askFirst", ask_first_field())]),
        output: z::object([("subAccountId", id().optional()), ("target", default_target().optional()), ("line", line_schema().optional()), ("stops", stops_field())]),
        tables: vec!["rebilling_settings"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Set the earlier rebilling again instead."),
        sensitive: Some(Sensitivity { agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::KeysPermissionsPayments) }),
        permission: permission(RoleAction::ManageSettings),
        examples: vec![json!({ "subAccountId": EXAMPLE_ID, "item": "texts" }), json!({ "target": { "clientPlanId": EXAMPLE_ID }, "item": "texts" })],
        handler: handler(clear),
        ..defaults()
    })
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account_scope(&ctx, Some("Every client's rebilling is the Account's to list"))?;
    let db = db_of(&ctx)?;
    let only = ctx.visibility.sub_accounts.clone();
    let q = text(&input, "q").map(|q| madops_base::shared::js::trim(q).to_lowercase());
    let item = text(&input, "item").unwrap_or_default().to_owned();
    let matching: Vec<_> = crate::store::all_clients(db, ClientOrder::Name, None)
        .await?
        .into_iter()
        .filter(|c| {
            c.deleted_at.is_none()
                && only.as_ref().is_none_or(|o| o.contains(&c.id))
                && q.as_ref().is_none_or(|q| q.is_empty() || c.name.to_lowercase().contains(q.as_str()))
        })
        .collect();
    let offset = text(&input, "cursor").map_or(Some(0), parse_int).unwrap_or(0).max(0) as usize;
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(25) as usize;
    let page: Vec<_> = matching.iter().skip(offset).take(limit).collect();
    let ids: Vec<String> = page.iter().map(|c| c.id.clone()).collect();
    let terms = rows(
        db,
        "SELECT s.id, public.running_client_plan(tenancy.account_id(), s.id)::text AS client_plan_id, t.rebill, t.markup_bps, t.currency, t.source
               FROM unnest($1::uuid[]) AS s (id)
               LEFT JOIN LATERAL public.rebilling_terms(tenancy.account_id(), s.id) t ON t.item = $2",
        &[Param::array(&ids), Param::from(item.as_str())],
    )
    .await?;
    let by_client: HashMap<String, &Row> = terms.iter().map(|t| (t.string("id"), t)).collect();
    let pricing = pricing_of(&ctx);
    let our = our_price_for(pricing.as_ref(), &ctx.tenant.account_id, guide_of(&ctx)).await;
    let won = |id: &str| by_client.get(id).copied().filter(|t| t.str("source").is_some());
    let lines: Vec<Line> = page.iter().map(|c| line_of(&item, won(&c.id), &c.currency, &our)).collect();
    let lines = wallet_priced(db, pricing.as_ref(), &ctx.tenant.account_id, lines).await?;
    let out: Vec<Value> = page
        .iter()
        .zip(lines.iter())
        .map(|(c, l)| {
            let mut row = Map::new();
            row.insert("subAccountId".into(), json!(c.id));
            row.insert("name".into(), json!(c.name));
            row.insert("brandId".into(), json!(c.brand_id));
            row.insert("clientPlanId".into(), json!(by_client.get(&c.id).and_then(|t| t.str("client_plan_id"))));
            row.extend(l.to_json());
            Value::Object(row)
        })
        .collect();
    Ok(json!({
        "rows": out,
        "cursor": if offset + limit < matching.len() { Value::String((offset + limit).to_string()) } else { Value::Null },
        "count": matching.len(),
    }))
}

fn list_tool() -> Tool {
    account_tool(Tool {
        name: "rebilling.list",
        for_agencies: true,
        title: "List every Sub-account's rebilling for a kind of usage",
        description: "Use this to read one kind of usage across the Sub-accounts you can reach, in name order: for each, whether it is rebilled, at what markup and price, our price, and which setting it follows (its own, its Client plan's, its Brand's or none), as rebilling.get answers that kind for it. Searchable by name (q).",
        input: madops_base::kit::list_query::with_query(page_input().extend([("item", rebill_item()), ("q", z::string().optional())]), "q"),
        output: z::object([
            ("rows", z::array(line_schema().extend([("subAccountId", id()), ("name", z::string()), ("brandId", id()), ("clientPlanId", id().nullable())]))),
            ("cursor", z::string().nullable()),
            ("count", z::number().int()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "item": "texts" })],
        handler: madops_base::kit::list_query::query_as("q", handler(list)),
        ..defaults()
    })
}

async fn defaults_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account_scope(&ctx, Some("A Brand's and a Client plan's rebilling defaults are the Account's"))?;
    let db = db_of(&ctx)?;
    let target = input.get("target").cloned().unwrap_or(Value::Null);
    let (kind, id) = target_of(&target);
    require_target(db, kind, &id).await?;
    let found = rows(
        db,
        "SELECT item, rebill, markup_bps FROM rebilling_settings WHERE account_id = tenancy.account_id() AND target_kind = $1 AND target_id = $2",
        &[Param::from(kind), Param::from(id.as_str())],
    )
    .await?;
    let mut held: HashMap<String, &Row> = HashMap::new();
    for r in &found {
        held.insert(r.string("item"), r);
    }
    let our = our_price_for(pricing_of(&ctx).as_ref(), &ctx.tenant.account_id, guide_of(&ctx)).await;
    let lines: Vec<Value> = REBILL_ITEMS
        .iter()
        .map(|item| {
            let s = held.get(*item);
            let rebill = s.and_then(|s| s.bool("rebill"));
            json!({ "item": item, "rebill": rebill, "markupBps": if rebill == Some(true) { json!(s.and_then(|s| s.i64("markup_bps"))) } else { Value::Null }, "ourPrice": { "amountMicros": num(our.of(item)), "currency": "USD" } })
        })
        .collect();
    Ok(json!({ "target": target, "lines": lines }))
}

fn defaults_tool() -> Tool {
    account_tool(Tool {
        name: "rebilling.defaults.get",
        for_agencies: true,
        title: "Read a Brand's or Client plan's rebilling default",
        description: "What a Brand or a Client plan itself holds for each kind of usage, which its Sub-accounts follow unless something more specific is set: rebill is null when it holds no setting for the kind, false when it is set not to rebill (a Client plan's then wins over its Brand's), and true with its markup in basis points; ourPrice is what the Account pays for the commonest of its prices (rebilling.prices.list has them all). What wins for one Sub-account is rebilling.get.",
        input: z::object([("target", json_param(default_target()))]),
        output: z::object([
            ("target", default_target()),
            ("lines", z::array(z::object([("item", rebill_item()), ("rebill", z::boolean().nullable()), ("markupBps", z::number().int().nullable()), ("ourPrice", money())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "target": { "brandId": EXAMPLE_ID } })],
        handler: handler(defaults_get),
        ..defaults()
    })
}

async fn prices_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let currency = one(db_of(&ctx)?, "SELECT currency FROM rebilling_currency WHERE account_id = tenancy.account_id()", &[]).await?.and_then(|r| r.str("currency")).unwrap_or_else(|| "USD".to_owned());
    let markup = input.get("markupBps").and_then(Value::as_i64).map(|bps| (bps, currency.clone()));
    let found = match pricing_of(&ctx) {
        None => Vec::new(),
        Some(p) => p.kind_prices(&ctx.tenant.account_id, text(&input, "item").unwrap_or_default(), markup).await?,
    };
    let prices: Vec<Value> = found
        .iter()
        .map(|p| {
            json!({
                "item": p.item,
                "per": p.per,
                "ourPrice": { "amountMicros": num(p.ours), "currency": "USD" },
                "price": p.theirs.map(|t| json!({ "amountMicros": num(t), "currency": currency })),
            })
        })
        .collect();
    Ok(json!({ "prices": prices }))
}

fn prices_tool() -> Tool {
    account_tool(Tool {
        name: "rebilling.prices.list",
        for_agencies: true,
        title: "List every price a kind of usage stands for",
        description: "Every price behind one kind of usage, such as each type of phone number or each carrier's registration fee: what the Account pays for `per` units, and with markupBps what a client would pay at that markup, in the currency clients are rebilled in. Other countries' texts, calls and numbers have prices of their own, at the same markup.",
        input: z::object([("item", rebill_item()), ("markupBps", z::coerce_number().int().gte(0).lte(1_000_000).optional())]),
        output: z::object([("prices", z::array(z::object([("item", z::string()), ("per", z::number().int()), ("ourPrice", money()), ("price", money().nullable())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "item": "registrations", "markupBps": 20000 })],
        handler: handler(prices_list),
        ..defaults()
    })
}

async fn report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account_scope(&ctx, Some("The rebilling margin is the Account's; Sub-accounts see only the Account's prices in their usage"))?;
    let from = text(&input, "from").unwrap_or_default();
    let to = text(&input, "to").unwrap_or_default();
    if madops_base::json::js_cmp(to, from).is_lt() {
        return Err(invalid("to", format!("The range {from} to {to} ends before it starts.")).into());
    }
    let db = db_of(&ctx)?;
    let sub_account_id = text(&input, "subAccountId");
    if let Some(sub) = sub_account_id {
        load(db, sub).await?;
    }
    let mut ask = Map::new();
    ask.insert("from".into(), json!(from));
    ask.insert("to".into(), json!(to));
    for key in ["subAccountId", "kind", "by"] {
        if let Some(v) = input.get(key) {
            ask.insert(key.into(), v.clone());
        }
    }
    let usage = match ctx.tools().call(MARGIN_USAGE, Value::Object(ask)).await? {
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => return Ok(json!({ "rows": [] })),
        CallResult::Err(error) => return Err(error.into()),
        CallResult::Ok { data, .. } => data.get("rows").and_then(Value::as_array).cloned().unwrap_or_default(),
    };
    let ids: Vec<_> = usage.iter().map(|u| u.get("subAccountId").and_then(Value::as_str).unwrap_or_default()).collect::<IndexSet<_>>().into_iter().map(str::to_owned).collect();
    let clients = crate::store::find_clients(db, &ids).await?;
    let mut out = Vec::new();
    for u in &usage {
        let sub = u.get("subAccountId").and_then(Value::as_str).unwrap_or_default();
        let Some(client) = clients.get(sub) else { continue };
        let cost = u.get("cost").cloned().unwrap_or(Value::Null);
        let charged = u.get("charged").cloned().unwrap_or(Value::Null);
        let cost_currency = cost.get("currency").cloned().unwrap_or(Value::Null);
        let margin = if charged.is_null() || charged.get("currency").cloned().unwrap_or(Value::Null) != cost_currency {
            Value::Null
        } else {
            let amount = |v: &Value| v.get("amountMicros").and_then(Value::as_f64).unwrap_or(0.0);
            json!({ "amountMicros": num(amount(&charged) - amount(&cost)), "currency": cost_currency })
        };
        out.push(json!({
            "subAccountId": sub,
            "name": client.name,
            "period": u.get("period").cloned().unwrap_or(Value::Null),
            "kind": u.get("kind").cloned().unwrap_or(Value::Null),
            "units": u.get("units").cloned().unwrap_or(Value::Null),
            "cost": cost,
            "charged": charged,
            "margin": margin,
        }));
    }
    Ok(json!({ "rows": out }))
}

fn report_tool() -> Tool {
    account_tool(Tool {
        name: "rebilling.report",
        for_agencies: true,
        title: "Report each Sub-account's rebilling margin",
        description: "Per Sub-account in reach, period and kind of usage: units, what it cost the Account at our prices, what the client was charged at the Account's prices, and the margin. Usage a client was not charged for is a row of its own, with charged and margin null. Figures come from the Wallet's usage events and ledger, never from the Activity log.",
        input: z::object([
            ("from", local_date()),
            ("to", local_date()),
            ("subAccountId", id().optional()),
            ("kind", rebill_item().optional()),
            ("by", z::enumeration(&["day", "month"]).optional()),
        ]),
        output: z::object([(
            "rows",
            z::array(z::object([
                ("subAccountId", id()),
                ("name", z::string()),
                ("period", z::string()),
                ("kind", rebill_item()),
                ("units", z::number().int()),
                ("cost", money()),
                ("charged", money().nullable()),
                ("margin", money().nullable()),
            ])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        includes: vec![MARGIN_USAGE],
        examples: vec![json!({ "from": "2026-11-01", "to": "2026-11-05" })],
        handler: handler(report),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![set_tool(), set_preview_tool(), clear_tool(), get_tool(), list_tool(), defaults_tool(), prices_tool(), report_tool()]
}

pub fn register(module: Module) -> Module {
    module.keyed::<dyn RecordUndoTarget>(REBILLING_KIND, Arc::new(RebillingUndo))
}

pub fn provide(_platform: &Platform) {
    register_kind_hooks(REBILLING_KIND, KindHooks { read_by: Some("rebilling.get".to_owned()), ..KindHooks::default() }, "");
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use futures::future::{Either, select};
use madops_base::context::{BusinessEventInput, ChangeLine};
use madops_base::context::{Ctx, OutsideAgain, OutsideOptions, Services};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError, WaitsFor};
use madops_base::ids::new_id;
use madops_base::json::stringify;
use madops_base::kit::{UsageWhere, record_usage};
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::params;
use madops_base::record::{Place, changed, db_of, one, place_of};
use madops_base::seams::declared::account::ai_switches;
use madops_base::seams::declared::wallet::{ClientUnitsAsk, UnitsAsk, UsageAsk, UsageCost, UsagePricing};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, schedule_event};
use madops_base::secrets::secrets;
use madops_base::shared::ai::{ai_feature_name, is_ai_feature};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, HeldReservation, ReserveRequest, RoleAction};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::caps::agent_cap;
use crate::items::{AiPlace, ai_place_of, in_place};
use crate::ports::{ModelError, ModelFile, ModelMessage, ModelPort, ModelReply, ModelRequest, ModelToolSpec, PortError, SearchPage, SearchProvider, SearchRequest};

pub const AI_MODULE: &str = "ai";
pub const OWN_KEY_PURPOSE: &str = "ai.own-key";
pub const CALL_KIND: &str = "ai-call";
pub const OWN_KEY_KIND: &str = "ai-own-key";
pub const IMAGE_ITEM: &str = "ai.image";
pub const VIDEO_ITEM: &str = "ai.video";
pub const VIDEO_SECONDS: f64 = 8.0;
pub const TOKENS_ITEM: &str = madops_base::pricing::NEON_ITEM;
pub const FLASH_ITEM: &str = "ai";
pub const TOKENS_PRO_ITEM: &str = "ai.pro";
pub const SEARCH_ITEM: &str = "ai.search";
pub const SEARCH_KIND: &str = "ai-search";
pub const VOICE_ITEM: &str = "ai.voice";
pub const VOICE_BLOCK_MINUTES: i64 = 5;
pub const PRICED_PER: f64 = 1_000_000.0;

pub const TOO_LONG_FOR_MODEL: &str = "This is more than the AI model can read at once, so it was not answered and nothing was charged for it. Send less: shorter text, or fewer or smaller files.";
pub const NO_ANSWER: &str = "AI could not answer just now. Nothing was charged; please try again in a moment.";
pub const MODEL_TURNED_DOWN: &str = "The AI model turned this request down, so it was not answered and nothing was charged. Try rewording it, or send less at once.";

pub const MODEL_CALL_MS: u64 = 5 * 60_000;
pub const HEDGE_AFTER_MS: u64 = 15_000;
const REPLY_HEDGE_MS: u64 = 8_000;
const AGENT_CALL_MS: i64 = 30_000;

pub const TURN_CLOSE_TOOL: &str = "ai.turns.close";
pub const TURN_REST_EVENT: &str = "ai.turn.rested";
pub const TURN_REST_MS: i64 = 60 * 60_000;

pub fn turn_close_key(turn_key: &str) -> String {
    format!("ai.turn:{turn_key}")
}

pub fn own_key_attention_key(sub_account_id: &str) -> String {
    format!("ai-own-key:{sub_account_id}")
}

pub fn money(amount_micros: i64, currency: &str) -> Value {
    json!({ "amountMicros": amount_micros, "currency": currency })
}

fn amount(a: &madops_base::seams::declared::wallet::Amount) -> Value {
    money(a.amount_micros, &a.currency)
}

pub type ModelChoice = BTreeMap<String, String>;

pub struct GatewayOptions {
    pub provider: Arc<dyn ModelPort>,
    pub own_providers: BTreeMap<String, Arc<dyn ModelPort>>,
    pub models: ModelChoice,
    pub own_models: BTreeMap<String, ModelChoice>,
    pub pro: Option<String>,
    pub calls_per_reply: i64,
    pub max_output_tokens: Option<i64>,
    /// None: the default hedge; Some(None): never hedge.
    pub hedge_after_ms: Option<Option<u64>>,
    pub cache_ttl_ms: i64,
    pub search: Option<SearchProvider>,
}

pub const DEFAULT_TEXT_MODEL: &str = "gemini-4-neon";

pub fn default_models() -> ModelChoice {
    [
        ("text", DEFAULT_TEXT_MODEL),
        ("image", "gemini-nano-banana-2.1"),
        ("transcribe", "gemini-3.8-flash"),
        ("speech", "gemini-2.5-flash-preview-tts"),
        ("embed", "text-embedding-005"),
        ("video", "veo-3.1-generate-001"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

pub const DEFAULT_PRO_MODEL: &str = "gemini-4-argon";

pub fn default_own_models() -> BTreeMap<String, ModelChoice> {
    let choice = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<ModelChoice>();
    BTreeMap::from([
        (
            "openai".to_owned(),
            choice(&[("text", "gpt-5-mini"), ("image", "gpt-image-1"), ("transcribe", "gpt-4o-mini-transcribe"), ("speech", "gpt-4o-mini-tts"), ("embed", "text-embedding-3-small")]),
        ),
        ("anthropic".to_owned(), choice(&[("text", "claude-haiku-4-5")])),
    ])
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentRef {
    pub kind: String,
    pub id: String,
    pub name: String,
}

impl AgentRef {
    pub fn to_value(&self) -> Value {
        json!({ "kind": self.kind, "id": self.id, "name": self.name })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TurnAsk {
    pub id: String,
    pub max_calls: i64,
    pub hold: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GatewayRequest {
    pub feature: String,
    pub kind: Option<String>,
    pub timeout_ms: Option<i64>,
    pub messages: Vec<ModelMessage>,
    pub tools: Option<Vec<ModelToolSpec>>,
    pub files: Option<Vec<ModelFile>>,
    pub agent: Option<AgentRef>,
    pub turn: Option<TurnAsk>,
    pub phone: bool,
    pub tier: Option<String>,
    pub thinking: Option<String>,
    pub cache_source: Option<String>,
    pub voice: Option<String>,
    pub seconds: Option<f64>,
    pub response_schema: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AiUsage {
    pub provider: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost: Option<Value>,
    pub own_key: bool,
    pub cached: bool,
}

impl AiUsage {
    pub fn to_value(&self) -> Value {
        json!({
            "provider": self.provider,
            "model": self.model,
            "inputTokens": self.input_tokens,
            "outputTokens": self.output_tokens,
            "cost": self.cost.clone().unwrap_or(Value::Null),
            "ownKey": self.own_key,
            "cached": self.cached,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GatewayAnswer {
    pub call_id: String,
    pub reply: ModelReply,
    pub usage: AiUsage,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TokenPrices {
    pub input: Option<Value>,
    pub output: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextPrices {
    pub model: String,
    pub own_key: bool,
    pub everyday: Option<TokenPrices>,
    pub larger: Option<TokenPrices>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SearchAnswer {
    pub grounded_answer_id: Option<String>,
    pub pages: Vec<SearchPage>,
    pub cost: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VoiceHold {
    Capped { reason: String },
    Held { reservation_id: Option<String> },
    Refused { reason: String },
}

pub struct VoiceCall {
    pub id: String,
    pub minutes: i64,
    pub reservation_id: Option<String>,
    pub provider_ref: String,
    pub agent_id: String,
    pub agent_name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OwnKeyRow {
    pub provider: String,
    pub key_secret_id: String,
    pub status: String,
    pub version: String,
}

pub async fn own_key_of(db: &Db, place: &Place) -> Result<Option<OwnKeyRow>, Error> {
    let row = one(db, "SELECT provider, key_secret_id::text, status, version::text FROM ai_own_keys WHERE sub_account_id = $1 AND account_id = $2", params![&place.sub_account_id, &place.account_id])
        .await?;
    Ok(row.map(|r| OwnKeyRow { provider: r.string("provider"), key_secret_id: r.string("key_secret_id"), status: r.string("status"), version: r.string("version") }))
}

pub fn pricing(ctx: &Ctx) -> Option<Arc<dyn UsagePricing>> {
    ctx.services.seams().find::<dyn UsagePricing>()
}

pub async fn priced(pricing: &dyn UsagePricing, account_id: &str, sub_account_id: Option<&str>, item: &str, quantity: f64, quantity_out: Option<f64>) -> Result<UsageCost, Error> {
    pricing.cost(&UsageAsk { account_id: account_id.into(), sub_account_id: sub_account_id.map(Into::into), item: item.into(), quantity, quantity_out }).await
}

async fn listed(pricing: &dyn UsagePricing, account: &str, item: &str) -> Result<bool, Error> {
    let prices = pricing.ours(account, &[UnitsAsk { item: item.into(), units: 1.0 }]).await?;
    Ok(prices.first().is_some_and(Option::is_some))
}

async fn cached_item(ctx: &Ctx, item: &str, cached: i64) -> Result<Option<&'static str>, Error> {
    let key = match item {
        TOKENS_ITEM => "ai.neon.cached",
        FLASH_ITEM => "ai.cached",
        TOKENS_PRO_ITEM => "ai.pro.cached",
        _ => return Ok(None),
    };
    let Some(pricing) = pricing(ctx).filter(|_| cached > 0) else { return Ok(None) };
    Ok(listed(pricing.as_ref(), &ctx.tenant.account_id, key).await?.then_some(key))
}

fn add_cost(total: &mut UsageCost, extra: UsageCost) {
    total.ours.amount_micros += extra.ours.amount_micros;
    if let (Some(total), Some(extra)) = (&mut total.theirs, extra.theirs) {
        total.amount_micros += extra.amount_micros;
    }
}

async fn token_price(ctx: &Ctx, pricing: &dyn UsagePricing, place: &AiPlace, item: &str, input: i64, output: i64, cached: Option<i64>) -> Result<UsageCost, Error> {
    let cached = cached.unwrap_or(0).max(0).min(input);
    let rate = cached_item(ctx, item, cached).await?;
    let input = if rate.is_some() { input - cached } else { input };
    let sub = place.sub_account_id.as_deref();
    let mut total = priced(pricing, &place.account_id, sub, item, input as f64, Some(output as f64)).await?;
    if let Some(rate) = rate {
        add_cost(&mut total, priced(pricing, &place.account_id, sub, rate, cached as f64, None).await?);
    }
    Ok(total)
}

async fn search_hold(ctx: &Ctx, item: &str) -> Result<Option<String>, Error> {
    match ctx.services.reserve(ReserveRequest { item: item.into(), units: 1.0, sub_account_id: None, hold_days: None }).await? {
        Some(HeldReservation::Refused { reason, message, .. }) => {
            let cap = reason == "daily_cap" || reason == "monthly_cap";
            Err(quota(if cap { format!("Web search is paused: {message}") } else { format!("Web search is paused until the Wallet is funded. {message}") }))
        }
        Some(HeldReservation::Reserved { id, .. }) => Ok(Some(id)),
        None => Ok(None),
    }
}

pub fn cost_of(priced: &UsageCost) -> Value {
    priced.theirs.as_ref().map_or_else(|| amount(&priced.ours), amount)
}

pub fn ours_of(priced: &UsageCost) -> Value {
    amount(&priced.ours)
}

/// readsAiCost: whether the caller is shown what AI costs.
pub async fn reads_ai_cost(ctx: &Ctx) -> Result<bool, Error> {
    let shown = ctx.services.shown_prices(&[(VOICE_ITEM.to_owned(), 0.0)], vec![Some((0, "USD".to_owned()))]).await?;
    Ok(match shown {
        None => true,
        Some(list) => list.first().is_none_or(Option::is_some),
    })
}

fn sentence(feature: &str) -> String {
    let name = ai_feature_name(feature).unwrap_or(feature);
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn provider_said(failure: &str, request_id: &str, kind: &str, said: &str) {
    eprintln!("{}", json!({ "level": "WARN", "message": "ai.gateway provider failed", "requestId": request_id, "kind": kind, "failure": failure, "provider": said }));
}

async fn cap_refusal(ctx: &Ctx, place: &Place, id: &str, name: &str, estimate: Option<&CostEstimate>) -> Result<Option<String>, Error> {
    let cap = agent_cap(ctx, place, id, false, estimate).await?;
    let name = if name.is_empty() { "This Live AI agent" } else { name };
    if cap.capped && cap.rate_missing {
        return Ok(Some(format!("An exchange rate is missing. {name} cannot check its daily spending cap until a rate is available.")));
    }
    Ok(cap.capped.then(|| format!("{name} reached its daily spending cap. It answers again after midnight ({}), or when an Admin raises its cap.", cap.resets_at)))
}

pub async fn check_live_spend<'a>(ctx: &'a Ctx, place: &Place) -> Result<Option<&'a str>, Error> {
    let principal = &ctx.tenant.principal;
    if principal.kind != PrincipalKind::LiveAiAgent {
        return Ok(None);
    }
    if let Some(reason) = cap_refusal(ctx, place, &principal.id, "", ctx.cost_estimate.as_ref()).await? {
        return Err(quota(reason));
    }
    Ok(Some(&principal.id))
}

fn quota(message: String) -> Error {
    ToolError::new(ErrorCode::QuotaExceeded, message).into()
}

fn sub_place(place: &AiPlace) -> Option<Place> {
    place.sub_account_id.as_ref().map(|sub| Place { sub_account_id: sub.clone(), account_id: place.account_id.clone() })
}

static DETACHED: Mutex<Vec<Weak<dyn Services>>> = Mutex::new(Vec::new());

fn detach_once(ctx: &Ctx) -> bool {
    let mut held = DETACHED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    held.retain(|w| w.strong_count() > 0);
    let here = Arc::as_ptr(&ctx.services) as *const ();
    if held.iter().any(|w| w.as_ptr() as *const () == here) {
        return false;
    }
    held.push(Arc::downgrade(&ctx.services));
    true
}

/// Runs slow work outside the call's transaction once per call, as asked-again reads; in place otherwise.
pub async fn slow<T, F, Fut>(ctx: &Ctx, in_place: bool, work: F) -> Result<T, Error>
where
    T: Send + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
{
    if in_place || !detach_once(ctx) {
        return work().await;
    }
    let slot: Arc<Mutex<Option<Result<T, Error>>>> = Arc::new(Mutex::new(None));
    let taken: Arc<Mutex<Option<F>>> = Arc::new(Mutex::new(Some(work)));
    let (s, t) = (slot.clone(), taken.clone());
    let outside = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    let work = t.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                    let Some(work) = work else { return Ok(Value::Null) };
                    let out = work().await;
                    let failed = out.as_ref().err().map(ToString::to_string);
                    *s.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(out);
                    match failed {
                        Some(said) => Err(Error::other(said)),
                        None => Ok(Value::Null),
                    }
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) }),
        )
        .await;
    let ran = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    match (ran, outside) {
        (Some(out), _) => out,
        (None, Err(_)) | (None, Ok(_)) => {
            let work = taken.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            match work {
                Some(work) => work().await,
                None => Err(Error::other("ai.gateway: the slow work neither ran nor came back")),
            }
        }
    }
}

async fn hedged(port: Arc<dyn ModelPort>, request: ModelRequest, left_ms: Option<f64>, hedge_ms: Option<u64>) -> Result<ModelReply, PortError> {
    let deadline = left_ms.map(|ms| tokio::time::Instant::now() + Duration::from_millis(ms.max(0.0).ceil() as u64));
    let attempt = |again: bool| {
        let port = port.clone();
        let mut request = request.clone();
        if again {
            request.request_id = format!("{}-again", request.request_id);
        }
        request.timeout = deadline.map(|at| at.saturating_duration_since(tokio::time::Instant::now()));
        Box::pin(async move {
            match deadline {
                Some(limit) => match tokio::time::timeout_at(limit, port.generate(request)).await {
                    Ok(out) => out,
                    Err(_) => Err(PortError::Model(ModelError::new("timeout", "The model did not answer in time."))),
                },
                None => port.generate(request).await,
            }
        })
    };
    let first = attempt(false);
    let Some(hedge) = hedge_ms.filter(|h| left_ms.is_none_or(|left| left > *h as f64)) else {
        return first.await;
    };
    let late = Box::pin(tokio::time::sleep(Duration::from_millis(hedge)));
    let first = match select(first, late).await {
        Either::Left((Err(error), _)) if matches!(error.failure(), Some("timeout" | "unavailable")) => return attempt(true).await,
        Either::Left((out, _)) => return out,
        Either::Right((_, first)) => first,
    };
    let second = attempt(true);
    match select(first, second).await {
        Either::Left((Ok(value), _)) | Either::Right((Ok(value), _)) => Ok(value),
        Either::Left((Err(error), second)) => second.await.map_err(|_| error),
        Either::Right((Err(_), first)) => first.await,
    }
}

pub struct Gateway {
    pub options: GatewayOptions,
}

struct Recorded<'a> {
    call_id: &'a str,
    turn_key: &'a str,
    turn_open: bool,
    turn_id: Option<&'a str>,
    reservation_id: Option<&'a str>,
    request: &'a GatewayRequest,
    kind: &'a str,
    item: Option<&'a str>,
    region: Option<&'a str>,
    request_id: &'a str,
    usage: &'a AiUsage,
    cached_input_tokens: Option<i64>,
    images: i64,
    seconds: i64,
    ours: Option<&'a Value>,
    ms: Option<i64>,
}

impl Gateway {
    pub fn new(mut options: GatewayOptions) -> Self {
        if options.pro.as_ref() == options.models.get("text") {
            options.pro = None;
        }
        Self { options }
    }

    pub fn model(&self, kind: &str) -> String {
        self.options.models.get(kind).cloned().unwrap_or_default()
    }

    pub async fn require_feature(&self, ctx: &Ctx, feature: &str) -> Result<(), Error> {
        if ctx.tenant.principal.kind == PrincipalKind::App && !ctx.services.may_do(AI_MODULE, RoleAction::Create).await? {
            return Err(ToolError::forbidden("The App's scopes do not include ai.create: an Admin must approve the AI scope before it can use AI.").into());
        }
        let Some(sub) = ctx.tenant.sub_account_id.as_deref() else { return Ok(()) };
        if !is_ai_feature(Some(feature)) {
            return Ok(());
        }
        let Some(switches) = ai_switches(&ctx.services.seams()) else { return Ok(()) };
        let all = switches.of(&ctx.tenant.account_id, sub).await?;
        let Some(set) = all.get(feature) else { return Ok(()) };
        if set.on {
            return Ok(());
        }
        let by_account = matches!(set.set_by, madops_base::seams::declared::account::SwitchSetBy::Account);
        let message = if by_account {
            format!("{} is switched off for this Sub-account by its Account.", sentence(feature))
        } else {
            format!("{} is switched off in this Sub-account's AI settings; an Admin can switch it on.", sentence(feature))
        };
        Err(ToolError::forbidden(message).into())
    }

    async fn token_item(&self, ctx: &Ctx, model: Option<&str>) -> Result<&'static str, Error> {
        if model.is_some() && model == self.options.pro.as_deref() {
            return Ok(TOKENS_PRO_ITEM);
        }
        if model == Some(DEFAULT_TEXT_MODEL) {
            return madops_base::pricing::text_item(ctx).await;
        }
        Ok(FLASH_ITEM)
    }

    pub async fn text_prices(&self, ctx: &Ctx) -> Result<TextPrices, Error> {
        let place = ai_place_of(&ctx.tenant);
        let own = match sub_place(&place) {
            Some(sub) => own_key_of(db_of(ctx)?, &sub).await?,
            None => None,
        };
        let own_model = own.as_ref().and_then(|o| self.options.own_models.get(&o.provider)).and_then(|m| m.get("text"));
        let own_key = own_model.is_some();
        let model = own_model.cloned().unwrap_or_else(|| self.model("text"));
        let Some(pricing) = pricing(ctx).filter(|_| !own_key) else { return Ok(TextPrices { model, own_key, everyday: None, larger: None }) };
        let per = |item: &'static str| {
            let pricing = pricing.clone();
            let place = place.clone();
            async move {
                if let Some(sub) = place.sub_account_id.as_deref() {
                    let asks = [ClientUnitsAsk { item: item.into(), units: PRICED_PER, units_out: None }, ClientUnitsAsk { item: item.into(), units: 0.0, units_out: Some(PRICED_PER) }];
                    let client = pricing.client(&place.account_id, sub, &asks).await.unwrap_or(Some(vec![None, None]));
                    if let Some(client) = client {
                        let at = |i: usize| client.get(i).cloned().flatten().map(|a| amount(&a));
                        return Ok::<_, Error>(TokenPrices { input: at(0), output: at(1) });
                    }
                }
                let input = priced(pricing.as_ref(), &place.account_id, place.sub_account_id.as_deref(), item, PRICED_PER, Some(0.0)).await?;
                let output = priced(pricing.as_ref(), &place.account_id, place.sub_account_id.as_deref(), item, 0.0, Some(PRICED_PER)).await?;
                Ok(TokenPrices { input: Some(cost_of(&input)), output: Some(cost_of(&output)) })
            }
        };
        let everyday = per(self.token_item(ctx, Some(&model)).await?).await?;
        let larger = if self.options.pro.is_none() { None } else { Some(per(TOKENS_PRO_ITEM).await?) };
        Ok(TextPrices { model, own_key, everyday: Some(everyday), larger })
    }

    pub async fn call(&self, ctx: &Ctx, request: &GatewayRequest, in_place_call: bool) -> Result<GatewayAnswer, Error> {
        let db = db_of(ctx)?;
        let place = ai_place_of(&ctx.tenant);
        let sub = sub_place(&place);
        let kind = request.kind.clone().unwrap_or_else(|| "text".into());
        self.require_feature(ctx, &request.feature).await?;

        let own = match &sub {
            Some(sub) => own_key_of(db, sub).await?,
            None => None,
        };
        let own_model = own.as_ref().and_then(|o| self.options.own_models.get(&o.provider)).and_then(|m| m.get(&kind)).cloned();
        let use_own = own.is_some() && own_model.is_some();
        let mut port = self.options.provider.clone();
        let phone = request.phone && kind == "text";
        let pro = if request.tier.as_deref() == Some("pro") && kind == "text" && !use_own && !phone { self.options.pro.clone() } else { None };
        let mut model = if phone { crate::agents::definition::DEFAULT_PIPELINE_BRAIN.to_owned() } else { pro.clone().unwrap_or_else(|| self.model(&kind)) };
        let mut api_key = None;
        if let (true, Some(sub), Some(own)) = (use_own, &sub, &own) {
            let Some(own_port) = self.options.own_providers.get(&own.provider) else {
                return Err(own_key_refused(sub, &own.provider, &format!("This server cannot reach {}.", own.provider)));
            };
            port = own_port.clone();
            model = own_model.clone().unwrap_or_default();
            let Some(value) = secrets::get(db, &own.key_secret_id, OWN_KEY_PURPOSE).await? else {
                return Err(own_key_refused(sub, &own.provider, "The stored key is missing."));
            };
            api_key = Some(value);
        }
        let info = port.info().await?;

        let call_id = new_id();
        let principal = &ctx.tenant.principal;
        let mut agent = request.agent.clone();
        if principal.kind == PrincipalKind::LiveAiAgent && !agent.as_ref().is_some_and(|a| a.kind == "live-ai-agent" && a.id == principal.id) {
            agent = Some(AgentRef { kind: "live-ai-agent".into(), id: principal.id.clone(), name: String::new() });
        }
        let cache_key = match (&request.cache_source, &sub) {
            (Some(_), Some(sub)) => Some(self.cache_key(ctx, sub, request, &kind, &info.provider, &model, use_own)),
            _ => None,
        };
        if let Some(key) = &cache_key {
            let hit = one(
                db,
                &format!("SELECT reply FROM ai_cache WHERE {} AND account_id = $2 AND key = $3 AND expires_at > now()", in_place(1)),
                params![place.sub_account_id.clone(), &place.account_id, key],
            )
            .await?;
            if let Some(hit) = hit {
                let usage = AiUsage {
                    provider: info.provider.clone(),
                    model: model.clone(),
                    input_tokens: 0,
                    output_tokens: 0,
                    cost: if use_own { None } else { Some(money(0, "USD")) },
                    own_key: use_own,
                    cached: true,
                };
                let request_id = new_id();
                self.record(
                    ctx,
                    &place,
                    Recorded {
                        call_id: &call_id,
                        turn_key: &call_id,
                        turn_open: false,
                        turn_id: None,
                        reservation_id: None,
                        request,
                        kind: &kind,
                        item: None,
                        region: None,
                        request_id: &request_id,
                        usage: &usage,
                        cached_input_tokens: None,
                        images: 0,
                        seconds: 0,
                        ours: None,
                        ms: None,
                    },
                    &agent,
                )
                .await?;
                return Ok(GatewayAnswer { call_id, reply: ModelReply(hit.value("reply")), usage });
            }
        }

        if let (Some(agent), Some(sub)) = (&agent, &sub) {
            if agent.kind == "live-ai-agent" {
                let estimate = if use_own { None } else { ctx.cost_estimate.as_ref() };
                if let Some(reason) = cap_refusal(ctx, sub, &agent.id, &agent.name, estimate).await? {
                    return Err(quota(reason));
                }
            }
        }

        let media = kind == "image" || kind == "video";
        let turn = if media { None } else { request.turn.clone() };
        let asked = (request.seconds.unwrap_or(VIDEO_SECONDS).ceil() as i64).max(1);
        let open = match &turn {
            None => None,
            Some(turn) => one(
                db,
                &format!(
                    "SELECT turn_key::text, reservation_id::text, count(*)::int AS calls FROM ai_calls
              WHERE {} AND account_id = $2 AND turn_id = $3 AND turn_open AND model = $4 AND own_key = $5
              GROUP BY turn_key, reservation_id ORDER BY min(at) DESC LIMIT 1",
                    in_place(1)
                ),
                params![place.sub_account_id.clone(), &place.account_id, &turn.id, &model, use_own],
            )
            .await?
            .map(|r| (r.string("turn_key"), r.str("reservation_id"), r.i64("calls").unwrap_or(0))),
        };
        let item = match kind.as_str() {
            "image" => IMAGE_ITEM,
            "video" => VIDEO_ITEM,
            _ => self.token_item(ctx, Some(&model)).await?,
        };
        let mut reservation_id = open.as_ref().and_then(|o| o.1.clone());
        if let (false, Some(open), Some(reservation)) = (use_own, &open, &reservation_id) {
            let sofar = self.turn_cost(ctx, &place, &open.0).await?;
            let each = (sofar.amount_micros as f64 / open.2.max(1) as f64).ceil() as i64;
            let next =
                CostEstimate { amount_micros: each.max(ctx.cost_estimate.as_ref().map_or(0, |e| e.amount_micros)), currency: sofar.currency.clone(), description: "The turn's next model call".into() };
            ctx.services.spends_on(reservation, place.sub_account_id.clone(), sofar, false, Some(next)).await?;
        }
        if !use_own && open.is_none() {
            let units = if kind == "video" {
                asked as f64
            } else {
                match &turn {
                    Some(turn) if kind != "image" => ((turn.max_calls as f64 / self.options.calls_per_reply as f64).ceil()).max(1.0),
                    _ => 1.0,
                }
            };
            let held = ctx.services.reserve(ReserveRequest { item: item.into(), units, sub_account_id: None, hold_days: None }).await?;
            if let Some(HeldReservation::Refused { reason, message, .. }) = &held {
                let cap = reason == "daily_cap" || reason == "monthly_cap";
                let what = if pro.is_some() { "The larger model" } else { "AI" };
                return Err(quota(if cap { format!("{what} is paused: {message}") } else { format!("{what} is paused until the Wallet is funded. {message}") }));
            }
            reservation_id = match held {
                Some(HeldReservation::Reserved { id, .. }) => Some(id),
                _ => None,
            };
        }

        let request_id = new_id();
        let began = Instant::now();
        let regions = info.regions.clone();
        let interactive = model == DEFAULT_TEXT_MODEL && matches!(request.feature.as_str(), "assistant" | "live-agents");
        let timeout_ms = if interactive && request.feature == "live-agents" {
            Some(request.timeout_ms.unwrap_or(AGENT_CALL_MS).min(AGENT_CALL_MS))
        } else {
            request.timeout_ms
        };
        let hedge = if kind == "text" && !use_own {
            let delay = if interactive { REPLY_HEDGE_MS } else { HEDGE_AFTER_MS };
            let delay = timeout_ms.map_or(delay, |ms| delay.min(ms.max(0) as u64 / 2));
            self.options.hedge_after_ms.unwrap_or(Some(delay))
        } else {
            None
        };
        let base = ModelRequest {
            request_id: request_id.clone(),
            kind: Some(kind.clone()),
            model: model.clone(),
            region: String::new(),
            messages: request.messages.clone(),
            tools: request.tools.clone(),
            files: request.files.clone(),
            voice: request.voice.clone(),
            response_schema: request.response_schema.clone(),
            api_key: api_key.clone(),
            seconds: if kind == "video" { Some(asked) } else { None },
            sub_account_id: place.sub_account_id.clone(),
            max_output_tokens: self.options.max_output_tokens,
            thinking: if (interactive || request.thinking.as_deref() == Some("low")) && pro.is_none() && !use_own { Some("low".into()) } else { None },
            timeout: None,
        };
        let video = kind == "video";
        let failing = own.clone().zip(sub.clone());
        let kind_said = kind.clone();
        let rid = request_id.clone();
        let attempted = slow(ctx, in_place_call, move || async move {
            let ends_at = if timeout_ms.is_some() || !video { Some(Instant::now() + Duration::from_millis(timeout_ms.map_or(MODEL_CALL_MS, |t| t.max(0) as u64))) } else { None };
            let mut last: Option<PortError> = None;
            for region in regions {
                let left = ends_at.map(|end| end.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0);
                if left.is_some_and(|l| l <= 0.0) {
                    if last.is_none() {
                        last = Some(PortError::Model(ModelError::new("timeout", "The model did not answer in time.")));
                    }
                    break;
                }
                let mut ask = base.clone();
                ask.region = region.clone();
                match hedged(port.clone(), ask, left, hedge).await {
                    Ok(reply) => return Ok::<_, Error>(Attempt::Answered(reply, region)),
                    Err(error) => {
                        let Some(failure) = error.failure().map(str::to_owned) else { return Err(error.into_error()) };
                        if failure == "invalid_key" {
                            if let Some((own, sub)) = &failing {
                                return Ok(Attempt::BadKey(own.clone(), sub.clone(), error.message()));
                            }
                        }
                        if failure == "too_long" {
                            return Err(ToolError::invalid(TOO_LONG_FOR_MODEL).into());
                        }
                        if failure == "rejected" {
                            if let PortError::Model(ModelError { ours: true, message, .. }) = &error {
                                return Err(ToolError::invalid(format!("{} Nothing was charged.", ends_with_stop(message.trim()))).into());
                            }
                            provider_said("rejected", &rid, &kind_said, &error.message());
                            return Err(ToolError::invalid(MODEL_TURNED_DOWN).into());
                        }
                        last = Some(error);
                    }
                }
            }
            Ok(Attempt::Unanswered(last))
        })
        .await?;
        let (reply, region) = match attempted {
            Attempt::Answered(reply, region) => (reply, region),
            Attempt::BadKey(own, sub, reason) => {
                self.mark_failing(ctx, &sub, &own, &reason);
                return Err(own_key_refused(&sub, &own.provider, &reason));
            }
            Attempt::Unanswered(last) => {
                let failure = last.as_ref().and_then(|l| l.failure().map(str::to_owned)).unwrap_or_else(|| "unavailable".into());
                provider_said(&failure, &request_id, &kind, &last.as_ref().map_or_else(|| "null".to_owned(), PortError::message));
                return Err(ToolError::new(ErrorCode::Internal, NO_ANSWER).into());
            }
        };

        let usage_of = reply.usage();
        let images = if reply.kind() == "image" { 1 } else { 0 };
        let seconds = match reply.kind() {
            "video" => asked.min((reply.seconds().ceil() as i64).max(1)),
            "transcript" | "speech" => reply.seconds().ceil() as i64,
            _ => 0,
        };
        let mut cost = None;
        let mut ours = None;
        if !use_own {
            if let Some(pricing) = pricing(ctx) {
                let p = if media {
                    let units = if item == IMAGE_ITEM { images } else { seconds };
                    priced(pricing.as_ref(), &place.account_id, place.sub_account_id.as_deref(), item, units as f64, None).await?
                } else {
                    token_price(ctx, pricing.as_ref(), &place, item, usage_of.input, usage_of.output, usage_of.cached).await?
                };
                ours = Some(ours_of(&p));
                cost = Some(cost_of(&p));
            }
        }
        let usage = AiUsage { provider: info.provider.clone(), model: model.clone(), input_tokens: usage_of.input, output_tokens: usage_of.output, cost, own_key: use_own, cached: false };

        let calls = open.as_ref().map_or(0, |o| o.2) + 1;
        let mut ends = match &turn {
            None => true,
            Some(turn) => turn.hold != Some(true) && (reply.kind() != "tool-calls" || calls >= turn.max_calls),
        };
        let turn_key = open.as_ref().map_or_else(|| call_id.clone(), |o| o.0.clone());
        if !ends && !use_own && (sub.is_none() || !self.plan_turn_close(ctx, &turn_key).await?) {
            ends = true;
        }
        let ms = began.elapsed().as_millis() as i64;
        self.record(
            ctx,
            &place,
            Recorded {
                call_id: &call_id,
                turn_key: &turn_key,
                turn_open: !ends,
                turn_id: turn.as_ref().map(|t| t.id.as_str()),
                reservation_id: reservation_id.as_deref(),
                request,
                kind: &kind,
                item: (!use_own).then_some(item),
                region: Some(&region),
                request_id: &request_id,
                usage: &usage,
                cached_input_tokens: usage_of.cached,
                images,
                seconds,
                ours: ours.as_ref(),
                ms: Some(ms),
            },
            &agent,
        )
        .await?;
        if let (false, Some(reservation)) = (use_own, &reservation_id) {
            let so_far = self.turn_cost(ctx, &place, &turn_key).await?;
            ctx.services.spends_on(reservation, place.sub_account_id.clone(), so_far, true, None).await?;
        }

        if ends && !use_own {
            if turn.is_some() {
                db.query(
                    &format!("UPDATE ai_calls SET turn_open = false WHERE {} AND account_id = $2 AND turn_key = $3 AND turn_open", in_place(1)),
                    params![place.sub_account_id.clone(), &place.account_id, &turn_key],
                )
                .await?;
                if open.is_some() {
                    cancel_events(db, &turn_close_key(&turn_key)).await?;
                }
            }
            self.charge_turn(ctx, &place, &turn_key, item, reservation_id.as_deref(), &request_id, seconds).await?;
        }

        if let Some(key) = &cache_key {
            db.query(
                "INSERT INTO ai_cache (sub_account_id, account_id, key, provider, model, reply, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6::jsonb, now() + make_interval(secs => $7))
         ON CONFLICT (sub_account_id, account_id, key) DO UPDATE SET reply = EXCLUDED.reply, created_at = now(), expires_at = EXCLUDED.expires_at",
                params![place.sub_account_id.clone(), &place.account_id, key, &info.provider, &model, Param::Text(stringify(&reply.0)), (self.options.cache_ttl_ms as f64) / 1000.0],
            )
            .await?;
        }
        let shown = match (&ours, ctx.our_prices) {
            (Some(ours), true) => AiUsage { cost: Some(ours.clone()), ..usage },
            _ => usage,
        };
        Ok(GatewayAnswer { call_id, reply, usage: shown })
    }

    async fn turn_cost(&self, ctx: &Ctx, place: &AiPlace, turn_key: &str) -> Result<CostEstimate, Error> {
        let (cost, currency) = if ctx.our_prices { ("account_cost_micros", "CASE WHEN bool_or(account_cost_micros IS NOT NULL) THEN 'USD' END") } else { ("cost_micros", "max(cost_currency)") };
        let row = one(
            db_of(ctx)?,
            &format!("SELECT sum({cost})::text AS cost, {currency} AS currency FROM ai_calls WHERE {} AND account_id = $2 AND turn_key = $3", in_place(1)),
            params![place.sub_account_id.clone(), &place.account_id, turn_key],
        )
        .await?;
        let amount = row.as_ref().and_then(|r| r.str("cost")).and_then(|c| c.parse::<f64>().ok()).unwrap_or(0.0) as i64;
        let currency = row.as_ref().and_then(|r| r.str("currency")).unwrap_or_else(|| "USD".into());
        Ok(CostEstimate { amount_micros: amount, currency, description: "What the model turn cost so far".into() })
    }

    #[allow(clippy::too_many_arguments)]
    async fn charge_turn(&self, ctx: &Ctx, place: &AiPlace, turn_key: &str, item: &str, reservation_id: Option<&str>, provider_ref: &str, seconds: i64) -> Result<(), Error> {
        let totals = one(
            db_of(ctx)?,
            &format!(
                "SELECT sum(input_tokens)::text AS input, sum(output_tokens)::text AS output, sum(images)::text AS images,
                        sum(least(input_tokens, greatest(0, cached_input_tokens)))::text AS cached FROM ai_calls WHERE {} AND account_id = $2 AND turn_key = $3 AND NOT waived",
                in_place(1)
            ),
            params![place.sub_account_id.clone(), &place.account_id, turn_key],
        )
        .await?;
        let n = |k: &str| totals.as_ref().and_then(|r| r.str(k)).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        let quantity = if item == IMAGE_ITEM {
            n("images")
        } else if item == VIDEO_ITEM {
            seconds as f64
        } else {
            n("input")
        };
        let mut usage = json!({ "key": format!("ai:{turn_key}"), "item": item, "quantity": quantity });
        if matches!(item, TOKENS_ITEM | TOKENS_PRO_ITEM | FLASH_ITEM) {
            usage["quantityOut"] = json!(n("output"));
            let cached = n("cached") as i64;
            if cached_item(ctx, item, cached).await?.is_some() {
                usage["quantityCached"] = json!(cached);
            }
        }
        if let Some(reservation) = reservation_id {
            usage["reservationId"] = json!(reservation);
        }
        usage["providerRef"] = json!(provider_ref);
        record_usage(&ctx.activity, &usage, UsageWhere::default())
    }

    async fn plan_turn_close(&self, ctx: &Ctx, turn_key: &str) -> Result<bool, Error> {
        let db = db_of(ctx)?;
        db.query("SAVEPOINT ai_turn_close", params![]).await?;
        let now = ctx.now();
        let planned = schedule_event(
            db,
            &ScheduledEventInput {
                data: Some(json!({ "turnKey": turn_key }).as_object().cloned().unwrap_or_default()),
                now: Some(now),
                tool: Some(TURN_CLOSE_TOOL.into()),
                ..ScheduledEventInput::new(turn_close_key(turn_key), TURN_REST_EVENT, now + TURN_REST_MS)
            },
        )
        .await;
        match planned {
            Ok(()) => {
                db.query("RELEASE SAVEPOINT ai_turn_close", params![]).await?;
                Ok(true)
            }
            Err(error) => {
                db.query("ROLLBACK TO SAVEPOINT ai_turn_close", params![]).await?;
                if error.pg_code() == Some("42501") { Ok(false) } else { Err(error) }
            }
        }
    }

    pub async fn close_turn(&self, ctx: &Ctx, turn_key: &str) -> Result<&'static str, Error> {
        let db = db_of(ctx)?;
        let place = place_of(&ctx.tenant)?;
        let open = one(
            db,
            "SELECT (extract(epoch FROM max(at)) * 1000)::bigint::text AS last, (array_agg(reservation_id ORDER BY at))[1]::text AS reservation_id,
              (array_agg(model ORDER BY at))[1] AS model,
              (array_agg(request_id ORDER BY at DESC))[1]::text AS request_id
         FROM ai_calls WHERE sub_account_id = $1 AND account_id = $2 AND turn_key = $3 AND turn_open",
            params![&place.sub_account_id, &place.account_id, turn_key],
        )
        .await?;
        let Some(open) = open else { return Ok("none") };
        let Some(last) = open.str("last") else { return Ok("none") };
        let rests = last.parse::<f64>().unwrap_or(0.0) as i64 + TURN_REST_MS;
        let now = ctx.now();
        if rests > now {
            schedule_event(
                db,
                &ScheduledEventInput {
                    data: Some(json!({ "turnKey": turn_key }).as_object().cloned().unwrap_or_default()),
                    now: Some(now),
                    tool: Some(TURN_CLOSE_TOOL.into()),
                    ..ScheduledEventInput::new(turn_close_key(turn_key), TURN_REST_EVENT, rests)
                },
            )
            .await?;
            return Ok("later");
        }
        let closed = db
            .execute("UPDATE ai_calls SET turn_open = false WHERE sub_account_id = $1 AND account_id = $2 AND turn_key = $3 AND turn_open", params![&place.sub_account_id, &place.account_id, turn_key])
            .await?;
        if closed == 0 {
            return Ok("none");
        }
        let model = open.str("model");
        let item = self.token_item(ctx, model.as_deref()).await?;
        let request_id = open.str("request_id").unwrap_or_else(|| turn_key.to_owned());
        self.charge_turn(ctx, &AiPlace::from(&place), turn_key, item, open.str("reservation_id").as_deref(), &request_id, 0).await?;
        Ok("closed")
    }

    /// (settled, turnKey) or None when nothing was open.
    pub async fn settle_turn(&self, ctx: &Ctx, turn_id: &str, charge: bool, call_id: Option<&str>) -> Result<Option<(&'static str, String)>, Error> {
        let db = db_of(ctx)?;
        let place = place_of(&ctx.tenant)?;
        if let Some(call_id) = call_id {
            let waived = one(
                db,
                "UPDATE ai_calls SET waived = true WHERE sub_account_id = $1 AND account_id = $2 AND turn_id = $3 AND id = $4 AND turn_open AND NOT waived RETURNING turn_key::text",
                params![&place.sub_account_id, &place.account_id, turn_id, call_id],
            )
            .await?;
            return Ok(waived.map(|r| ("dropped", r.string("turn_key"))));
        }
        let open = one(
            db,
            "SELECT turn_key::text, (array_agg(reservation_id ORDER BY at))[1]::text AS reservation_id, (array_agg(request_id ORDER BY at DESC))[1]::text AS request_id, (array_agg(model ORDER BY at))[1] AS model
         FROM ai_calls WHERE sub_account_id = $1 AND account_id = $2 AND turn_id = $3 AND turn_open GROUP BY turn_key ORDER BY min(at) LIMIT 1",
            params![&place.sub_account_id, &place.account_id, turn_id],
        )
        .await?;
        let Some(open) = open else { return Ok(None) };
        let turn_key = open.string("turn_key");
        db.query(
            "UPDATE ai_calls SET turn_open = false, waived = waived OR $4 WHERE sub_account_id = $1 AND account_id = $2 AND turn_key = $3 AND turn_open",
            params![&place.sub_account_id, &place.account_id, &turn_key, !charge],
        )
        .await?;
        cancel_events(db, &turn_close_key(&turn_key)).await?;
        let model = open.str("model");
        let item = self.token_item(ctx, model.as_deref()).await?;
        let reservation = open.str("reservation_id");
        let provider_ref = open.str("request_id").unwrap_or_else(|| turn_key.clone());
        if charge {
            self.charge_turn(ctx, &AiPlace::from(&place), &turn_key, item, reservation.as_deref(), &provider_ref, 0).await?;
            return Ok(Some(("charged", turn_key)));
        }
        if let Some(reservation) = reservation {
            record_usage(&ctx.activity, &json!({ "key": format!("ai:{turn_key}"), "item": item, "quantity": 0, "reservationId": reservation, "providerRef": provider_ref }), UsageWhere::default())?;
        }
        Ok(Some(("dropped", turn_key)))
    }

    pub async fn search(&self, ctx: &Ctx, query: &str, max_results: Option<i64>, panel: bool) -> Result<SearchAnswer, Error> {
        self.require_feature(ctx, "web-search").await?;
        let port = self.options.search.clone();
        #[cfg(feature = "harness")]
        let port = match madops_base::harness::bridge(&ctx.services.seams()) {
            Some(bridge) => Some(crate::bridged::search_provider(bridge).await?),
            None => port,
        };
        let Some(port) = port else {
            return Err(ToolError::new(ErrorCode::Internal, "The web search failed: this server has no search provider. Nothing was charged.").into());
        };
        let place = place_of(&ctx.tenant)?;
        let principal = ctx.tenant.principal.clone();
        if let SearchProvider::Grounded(_) = &port {
            if !panel || ctx.surface.as_str() != "in-app-assistant" || principal.kind != PrincipalKind::InAppAssistant || principal.on_behalf_of.is_none() || ctx.operation_id.is_none() {
                return Err(ToolError::forbidden("Open the assistant panel and ask your question there to see the web answer and its sources.").into());
            }
            match ctx.tools().call("settings.get", json!({ "key": "ai.gemini-web-search" })).await? {
                madops_base::context::CallResult::Err(error) => return Err(error.into()),
                madops_base::context::CallResult::Ok { data, .. } => {
                    if data.get("value") != Some(&Value::Bool(true)) {
                        return Err(ToolError::forbidden("The Account has not enabled Gemini web search. An Account admin can allow it in Agency Settings under Privacy.").into());
                    }
                }
            }
        }
        let agent_id = check_live_spend(ctx, &place).await?;
        let held_id = search_hold(ctx, SEARCH_ITEM).await?;
        let tokens = if matches!(&port, SearchProvider::Grounded(_)) {
            let item = self.token_item(ctx, Some(DEFAULT_TEXT_MODEL)).await?;
            Some((item, search_hold(ctx, item).await?))
        } else {
            None
        };
        let request_id = new_id();
        let mut pages: Vec<SearchPage> = Vec::new();
        let mut grounded: Option<Value> = None;
        let mut metered = None;
        let provider = match &port {
            SearchProvider::Plain(p) => p.provider().await?,
            SearchProvider::Grounded(p) => p.provider(),
        };
        match &port {
            SearchProvider::Grounded(p) => {
                let p = p.clone();
                let q = query.to_owned();
                match slow(ctx, false, move || async move { p.answer(&q, Duration::from_secs(30)).await }).await {
                    Ok((answer, usage)) => {
                        grounded = Some(answer);
                        metered = usage;
                    }
                    Err(_) => {
                        provider_said("unavailable", &request_id, "search", "Grounded search did not return an attributed answer.");
                        return Err(ToolError::new(ErrorCode::Internal, "The web search failed just now. Nothing was charged; try again in a moment.").into());
                    }
                }
            }
            SearchProvider::Plain(p) => {
                let p = p.clone();
                let ask = SearchRequest { request_id: request_id.clone(), query: query.to_owned(), max_results, sub_account_id: Some(place.sub_account_id.clone()) };
                let found = slow(ctx, false, move || async move { Ok(p.search(ask).await) }).await?;
                match found {
                    Ok(found) => pages = found,
                    Err(PortError::Other(error)) => return Err(error),
                    Err(error) => {
                        provider_said(error.failure().unwrap_or("unavailable"), &request_id, "search", &error.message());
                        return Err(ToolError::new(ErrorCode::Internal, "The web search failed just now. Nothing was charged; try again in a moment.").into());
                    }
                }
            }
        }
        let db = db_of(ctx)?;
        if let Some(answer) = &grounded {
            db.query(
                "INSERT INTO ai_grounded_answers (account_id, sub_account_id, id, user_id, principal_kind, principal_id, operation_id, answer)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                params![
                    &place.account_id,
                    &place.sub_account_id,
                    &request_id,
                    principal.on_behalf_of.clone(),
                    principal.kind.as_str(),
                    &principal.id,
                    ctx.operation_id.clone(),
                    Param::Text(stringify(answer))
                ],
            )
            .await?;
        }
        let m = metered.unwrap_or_default();
        let priced = match pricing(ctx) {
            Some(p) => {
                let mut total = priced(p.as_ref(), &place.account_id, Some(&place.sub_account_id), SEARCH_ITEM, 1.0, None).await?;
                if let Some((item, _)) = &tokens {
                    let usage = token_price(ctx, p.as_ref(), &AiPlace::from(&place), item, m.input_tokens, m.output_tokens, m.cached_input_tokens).await?;
                    add_cost(&mut total, usage);
                }
                Some(total)
            }
            None => None,
        };
        let cost = priced.as_ref().map(cost_of);
        let queries = grounded.as_ref().map(|g| g.pointer("/grounding/webSearchQueries").and_then(Value::as_array).map_or(0, Vec::len) as i64);
        db.query(
            "INSERT INTO ai_calls (sub_account_id, account_id, id, feature, principal_kind, principal_id, request_id, turn_key, reservation_id, kind, provider, model,
                             cost_micros, cost_currency, account_cost_micros, at, region, input_tokens, output_tokens, cached_input_tokens, reported_grounding_queries, agent_id, agent_kind)
       VALUES ($1, $2, $3, 'web-search', $4, $5, $3, $3, $6, 'search', $7, $12, $8, $9, $10, to_timestamp($11 / 1000.0), $13, $14, $15, $16, $17, $18, CASE WHEN $18::uuid IS NOT NULL THEN 'live-ai-agent' END)",
            params![
                &place.sub_account_id,
                &place.account_id,
                &request_id,
                principal.kind.as_str(),
                &principal.id,
                held_id.clone(),
                &provider,
                cost.as_ref().and_then(|c| c.get("amountMicros")).and_then(Value::as_i64),
                cost.as_ref().and_then(|c| c.get("currency")).and_then(Value::as_str).map(str::to_owned),
                priced.as_ref().map(|p| p.ours.amount_micros),
                ctx.now(),
                m.model.unwrap_or_else(|| "web-search".into()),
                m.region.clone(),
                m.input_tokens,
                m.output_tokens,
                m.cached_input_tokens,
                queries,
                agent_id
            ],
        )
        .await?;
        let snapshot = json!({ "query": query, "provider": provider, "pages": pages.iter().map(|p| p.url.clone()).collect::<Vec<_>>(), "cost": cost.clone().unwrap_or(Value::Null) });
        changed(ctx, SEARCH_KIND, &request_id, None, (&snapshot, 1));
        let mut usage = json!({ "key": format!("ai:search:{request_id}"), "item": SEARCH_ITEM, "quantity": 1 });
        if let Some(id) = &held_id {
            usage["reservationId"] = json!(id);
        }
        usage["providerRef"] = json!(request_id);
        record_usage(&ctx.activity, &usage, UsageWhere::default())?;
        if let Some((item, reservation)) = tokens {
            self.charge_turn(ctx, &AiPlace::from(&place), &request_id, item, reservation.as_deref(), &format!("{request_id}:tokens"), 0).await?;
        }
        let shown = if ctx.our_prices {
            priced.as_ref().map(ours_of)
        } else if reads_ai_cost(ctx).await? {
            cost
        } else {
            None
        };
        Ok(SearchAnswer { grounded_answer_id: grounded.map(|_| request_id), pages, cost: shown })
    }

    pub async fn hold_voice(&self, ctx: &Ctx, agent_id: &str, minutes: i64) -> Result<VoiceHold, Error> {
        let place = place_of(&ctx.tenant)?;
        let estimate = if let Some(p) = pricing(ctx) {
            let price = priced(p.as_ref(), &place.account_id, Some(&place.sub_account_id), VOICE_ITEM, minutes.max(1) as f64, None).await?;
            let cost = price.theirs.unwrap_or(price.ours);
            Some(CostEstimate { amount_micros: cost.amount_micros, currency: cost.currency, description: "Voice call".into() })
        } else {
            None
        };
        if let Some(reason) = cap_refusal(ctx, &place, agent_id, "", estimate.as_ref()).await? {
            return Ok(VoiceHold::Capped { reason });
        }
        let held = ctx.services.reserve(ReserveRequest { item: VOICE_ITEM.into(), units: minutes.max(1) as f64, sub_account_id: None, hold_days: None }).await?;
        Ok(match held {
            Some(HeldReservation::Refused { message, .. }) => VoiceHold::Refused { reason: message },
            Some(HeldReservation::Reserved { id, .. }) => VoiceHold::Held { reservation_id: Some(id) },
            None => VoiceHold::Held { reservation_id: None },
        })
    }

    pub async fn settle_voice(&self, ctx: &Ctx, call: &VoiceCall) -> Result<Option<Value>, Error> {
        if call.reservation_id.is_none() && call.minutes == 0 {
            return Ok(None);
        }
        let mut usage = json!({ "key": format!("ai-voice:{}", call.id), "item": VOICE_ITEM, "quantity": call.minutes });
        if let Some(r) = &call.reservation_id {
            usage["reservationId"] = json!(r);
        }
        usage["providerRef"] = json!(call.provider_ref);
        record_usage(&ctx.activity, &usage, UsageWhere::default())?;
        if call.minutes == 0 {
            return Ok(None);
        }
        let place = place_of(&ctx.tenant)?;
        let priced = match pricing(ctx) {
            Some(p) => Some(priced(p.as_ref(), &place.account_id, Some(&place.sub_account_id), VOICE_ITEM, call.minutes as f64, None).await?),
            None => None,
        };
        let cost = priced.as_ref().map(cost_of);
        let principal = &ctx.tenant.principal;
        let kept = db_of(ctx)?
            .execute(
                "INSERT INTO ai_calls (sub_account_id, account_id, id, feature, agent_kind, agent_id, agent_name, principal_kind, principal_id, request_id, turn_key, reservation_id,
                             kind, provider, model, seconds, cost_micros, cost_currency, account_cost_micros, at)
       VALUES ($1, $2, $3, 'live-agents', 'live-ai-agent', $4, $5, $6, $7, $3, $3, $8, 'voice', 'voice-rooms', 'voice', $9, $10, $11, $12, to_timestamp($13 / 1000.0))
       ON CONFLICT (account_id, id) DO NOTHING",
                params![
                    &place.sub_account_id,
                    &place.account_id,
                    &call.id,
                    &call.agent_id,
                    &call.agent_name,
                    principal.kind.as_str(),
                    &principal.id,
                    call.reservation_id.clone(),
                    call.minutes * 60,
                    cost.as_ref().and_then(|c| c.get("amountMicros")).and_then(Value::as_i64),
                    cost.as_ref().and_then(|c| c.get("currency")).and_then(Value::as_str).map(str::to_owned),
                    priced.as_ref().map(|p| p.ours.amount_micros),
                    ctx.now()
                ],
            )
            .await?;
        if kept > 0 {
            let snapshot = json!({ "feature": "live-agents", "kind": "voice", "minutes": call.minutes, "cost": cost.clone().unwrap_or(Value::Null), "key": "ours", "agent": { "kind": "live-ai-agent", "id": call.agent_id, "name": call.agent_name } });
            changed(ctx, CALL_KIND, &call.id, None, (&snapshot, 1));
        }
        Ok(cost)
    }

    #[allow(clippy::too_many_arguments)]
    fn cache_key(&self, ctx: &Ctx, place: &Place, request: &GatewayRequest, kind: &str, provider: &str, model: &str, own: bool) -> String {
        let files: Vec<Value> = request
            .files
            .clone()
            .unwrap_or_default()
            .iter()
            .map(|f| json!({ "name": f.name.clone().map_or(Value::Null, Value::String), "type": f.content_type, "sha": hex(&Sha256::digest(f.content_base64.as_bytes())) }))
            .collect();
        let principal = &ctx.tenant.principal;
        let mut hidden: Vec<String> = ctx.visibility.hidden_fields.iter().cloned().collect();
        hidden.sort();
        let said = json!([
            place.sub_account_id,
            if own { "own" } else { "ours" },
            provider,
            model,
            kind,
            request.feature,
            serde_json::to_value(&request.messages).unwrap_or(Value::Null),
            serde_json::to_value(request.tools.clone().unwrap_or_default()).unwrap_or(Value::Null),
            files,
            request.response_schema.clone().unwrap_or(Value::Null),
            request.cache_source,
            [json!(principal.kind.as_str()), json!(principal.id), principal.on_behalf_of.clone().map_or(Value::Null, Value::String), json!(ctx.tenant.permission_version)],
            hidden,
            ctx.visibility.only_assigned,
        ]);
        hex(&Sha256::digest(stringify(&said).as_bytes()))
    }

    async fn record(&self, ctx: &Ctx, place: &AiPlace, c: Recorded<'_>, agent: &Option<AgentRef>) -> Result<(), Error> {
        let db = db_of(ctx)?;
        let principal = &ctx.tenant.principal;
        let cost_micros = c.usage.cost.as_ref().and_then(|v| v.get("amountMicros")).and_then(Value::as_i64);
        let cost_currency = c.usage.cost.as_ref().and_then(|v| v.get("currency")).and_then(Value::as_str).map(str::to_owned);
        let ours_micros = c.ours.and_then(|v| v.get("amountMicros")).and_then(Value::as_i64);
        db.query(
            "INSERT INTO ai_calls (sub_account_id, account_id, id, feature, agent_kind, agent_id, agent_name, principal_kind, principal_id, request_id, turn_id, turn_key, turn_open,
                             reservation_id, kind, provider, model, region, own_key, cached, input_tokens, output_tokens, images, seconds, cost_micros, cost_currency, account_cost_micros, at, cached_input_tokens)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, to_timestamp($28 / 1000.0), $29)",
            params![
                place.sub_account_id.clone(),
                &place.account_id,
                c.call_id,
                &c.request.feature,
                agent.as_ref().map(|a| a.kind.clone()),
                agent.as_ref().map(|a| a.id.clone()),
                agent.as_ref().map(|a| a.name.clone()),
                principal.kind.as_str(),
                &principal.id,
                c.request_id,
                c.turn_id,
                c.turn_key,
                c.turn_open,
                c.reservation_id,
                c.kind,
                &c.usage.provider,
                &c.usage.model,
                c.region,
                c.usage.own_key,
                c.usage.cached,
                c.usage.input_tokens,
                c.usage.output_tokens,
                c.images,
                c.seconds,
                cost_micros,
                cost_currency,
                ours_micros,
                ctx.now(),
                c.cached_input_tokens
            ],
        )
        .await?;
        let mut snapshot = serde_json::Map::new();
        snapshot.insert("feature".into(), json!(c.request.feature));
        snapshot.insert("kind".into(), json!(c.kind));
        snapshot.insert("provider".into(), json!(c.usage.provider));
        snapshot.insert("model".into(), json!(c.usage.model));
        if let Some(item) = c.item {
            snapshot.insert("item".into(), json!(item));
        }
        snapshot.insert("region".into(), c.region.map_or(Value::Null, |r| json!(r)));
        snapshot.insert("inputTokens".into(), json!(c.usage.input_tokens));
        snapshot.insert("outputTokens".into(), json!(c.usage.output_tokens));
        if let Some(cached) = c.cached_input_tokens {
            snapshot.insert("cachedInputTokens".into(), json!(cached));
        }
        snapshot.insert("images".into(), json!(c.images));
        snapshot.insert("cost".into(), c.usage.cost.clone().unwrap_or(Value::Null));
        snapshot.insert("key".into(), json!(if c.usage.own_key { "own key" } else { "ours" }));
        snapshot.insert("ownKey".into(), json!(c.usage.own_key));
        snapshot.insert("cached".into(), json!(c.usage.cached));
        snapshot.insert("agent".into(), agent.as_ref().map_or(Value::Null, AgentRef::to_value));
        if let Some(ms) = c.ms {
            snapshot.insert("ms".into(), json!(ms));
        }
        changed(ctx, CALL_KIND, c.call_id, None, (&Value::Object(snapshot), 1));
        Ok(())
    }

    fn mark_failing(&self, ctx: &Ctx, place: &Place, own: &OwnKeyRow, reason: &str) {
        let tenant = ctx.tenant.clone();
        let place = place.clone();
        let own = own.clone();
        let reason = reason.to_owned();
        ctx.keep(Box::new(move |kept: Db| {
            Box::pin(async move {
                let changed_row = kept
                    .query(
                        "UPDATE ai_own_keys SET status = 'failing', failure = $4, version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND key_secret_id = $3 AND status = 'working' RETURNING version::text",
                        params![&place.sub_account_id, &place.account_id, &own.key_secret_id, &reason],
                    )
                    .await?;
                let Some(version) = changed_row.first().and_then(|r| r.str("version")) else { return Ok(()) };
                let version: i64 = version.parse().unwrap_or(0);
                let data = json!({ "provider": own.provider, "reason": reason, "attention": own_key_attention(&place.sub_account_id, &own.provider, &reason) });
                let event = BusinessEventInput::new("ai.own-key.failing", data.as_object().cloned().unwrap_or_default());
                let line = ChangeLine::new(
                    OWN_KEY_KIND,
                    place.sub_account_id.clone(),
                    json!({ "provider": own.provider, "status": "working" }).as_object().cloned(),
                    json!({ "provider": own.provider, "status": "failing", "failure": reason }).as_object().cloned(),
                    Some(version - 1),
                    version,
                );
                append_action(
                    &kept,
                    &tenant,
                    &ActionInput {
                        action: "ai.gateway.call".into(),
                        action_class: Some(ActionClass::Irreversible),
                        lines: vec![line],
                        events: vec![event],
                        reason: Some(format!("The provider refused this Sub-account's own {} key: {}", own.provider, reason)),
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
}

enum Attempt {
    Answered(ModelReply, String),
    BadKey(OwnKeyRow, Place, String),
    Unanswered(Option<PortError>),
}

fn ends_with_stop(text: &str) -> String {
    let trimmed = text.strip_suffix('.').or_else(|| text.strip_suffix('!')).unwrap_or(text);
    format!("{trimmed}.")
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn own_key_attention(sub_account_id: &str, provider: &str, reason: &str) -> Value {
    json!({
        "key": own_key_attention_key(sub_account_id),
        "kind": "ai-own-key",
        "title": format!("Your own {provider} key for AI stopped working"),
        "detail": format!("{provider} refused the key: {reason} AI in this Sub-account stops until you reconnect a new key or switch back to our models."),
        "about": { "kind": "ai-own-key", "id": sub_account_id },
        "fix": { "label": "Reconnect with a new key", "tool": null, "input": null, "url": madops_base::attention::fix_page(Some(sub_account_id), "settings/ai-own-keys") },
        "right": { "module": "ai", "action": "manage-settings" },
    })
}

pub fn own_key_refused(place: &Place, provider: &str, reason: &str) -> Error {
    let mut error =
        ToolError::invalid(format!("AI could not use this Sub-account's own {provider} key: {reason} An Admin can reconnect it with a new key, or switch back to our models. Nothing was charged."));
    error.waits_for = Some(WaitsFor { kind: "ai-own-key".into(), id: place.sub_account_id.clone() });
    error.setup = Some(true);
    error.into()
}

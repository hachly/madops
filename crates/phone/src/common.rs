// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use base64::Engine;
use madops_base::Platform;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::{USAGE_RECORDED, UsageWhere, reader_as, record_usage, sees_nothing};
use madops_base::record::attachments::FilePut;
use madops_base::record::{contact_sight, db_of, find_records, kind_spec, phone_country, place_of, record_names, record_tool, sees_record};
use madops_base::runtime::operations::operation_token;
use madops_base::reservations::{ReservationRoutes, Reservations};
use madops_base::seams::declared::records::{FileLinks, FilePlace, FileReads};
use madops_base::seams::declared::wallet::{ClientUnitsAsk, UnitsAsk, UsageAsk, UsagePricing};
use madops_base::shared::phone::{DEFAULT_PHONE_COUNTRY, dialable_phone, normalise_phone};
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{CopyRule, GuidePrice, HeldReservation, Permission, RoleAction, Tool};
use madops_base::visibility::{RecordAssignment, RecordVisibility, is_record_visible};
use serde_json::{Map, Value, json};

pub use madops_base::record::{Place, invalid, not_found};

use crate::carrier::PhoneCarrier;
use crate::prices::month_item_word;
use crate::store::{Where, where_of};

pub const RECORDING_FILE: &str = "phone-call-recording";
pub const GREETING_FILE: &str = "phone-greeting";
pub const DROP_FILE: &str = "phone-drop-recording";

pub fn playable_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => Some("audio/wav"),
        [b'I', b'D', b'3', ..] => Some("audio/mpeg"),
        [0xFF, second, ..] if second & 0xE6 == 0xE2 => Some("audio/mpeg"),
        _ => None,
    }
}

pub const MODULE: &str = "phone";
pub const SETTINGS: Permission = Permission { module: MODULE, action: RoleAction::ManageSettings };
pub const PHONE_VIEW: Permission = Permission { module: MODULE, action: RoleAction::View };
pub const SEND: Permission = Permission { module: "conversations", action: RoleAction::Send };
pub const CONVERSATIONS_VIEW: Permission = Permission { module: "conversations", action: RoleAction::View };
pub const CONVERSATIONS_EDIT: Permission = Permission { module: "conversations", action: RoleAction::Edit };

pub fn settings_right() -> Value {
    json!({ "module": MODULE, "action": "manage-settings" })
}

pub fn configuration() -> CopyRule {
    CopyRule { snapshots: "copy", shared_items: "link", reason: None }
}

pub fn call_data() -> CopyRule {
    CopyRule::not_applicable("Calls and carrier registrations belong to one Sub-account and its carrier account.")
}

pub fn phone_tool(mut tool: Tool) -> Tool {
    if tool.copy == CopyRule::not_applicable("") {
        tool.copy = call_data();
    }
    record_tool(tool)
}

pub const USD: &str = "USD";

pub fn money(amount_micros: i64) -> Value {
    json!({ "amountMicros": amount_micros, "currency": USD })
}

pub fn money_f(amount_micros: f64) -> Value {
    json!({ "amountMicros": js_number_value(amount_micros), "currency": USD })
}

pub fn js_number_value(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 { json!(n as i64) } else { json!(n) }
}

pub const PRICE_LOOKUP: i64 = 8_000;
pub const PRICE_CAMPAIGN: i64 = 15_000_000;
pub const PRICE_CALL_MINUTE: i64 = 14_000;
pub use madops_base::seams::declared::phone::PRICE_CALL_BLOCK_MINUTES;

pub const LOOKUP_ITEM: &str = "lookup";

static PLATFORM: OnceLock<Platform> = OnceLock::new();

pub fn set_platform(platform: &Platform) {
    let _ = PLATFORM.set(platform.clone());
}

pub fn platform() -> Result<&'static Platform, Error> {
    PLATFORM.get().ok_or_else(|| Error::other("The phone module was used before the server composed it."))
}

pub async fn carrier_for(_ctx: Option<&Ctx>) -> Result<PhoneCarrier, Error> {
    Ok(Deps::of_platform(platform()?).await?.carrier)
}

pub enum GreetingLinks {
    Records(Arc<dyn FileLinks>),
    #[cfg(feature = "harness")]
    Harness(Arc<dyn madops_base::harness::HarnessBridge>),
}

impl GreetingLinks {
    pub async fn public_url(&self, place: &FilePlace, file_id: &str) -> Result<String, Error> {
        match self {
            Self::Records(links) => Ok(links.public_url(place, file_id)),
            #[cfg(feature = "harness")]
            Self::Harness(bridge) => {
                let url = madops_base::seams::networks::bridge::call(bridge.as_ref(), "fakes/phone/links/publicUrl", vec![json!(place), json!(file_id)])
                    .await
                    .map_err(|thrown| Error::other(thrown.message))?;
                url.as_str().map(str::to_owned).ok_or_else(|| Error::other("The phone file link must be a URL."))
            }
        }
    }
}

#[derive(Clone)]
pub struct Deps {
    pub platform: Platform,
    pub carrier: PhoneCarrier,
    pub guide: Option<Option<GuidePrice>>,
    #[cfg(feature = "harness")]
    harness_files: Option<crate::carrier::harness::HarnessFiles>,
}

impl Deps {
    fn new(platform: &Platform, carrier: PhoneCarrier) -> Self {
        Self {
            platform: platform.clone(),
            carrier,
            guide: None,
            #[cfg(feature = "harness")]
            harness_files: None,
        }
    }

    pub async fn of(_ctx: &Ctx) -> Result<Self, Error> {
        Self::of_platform(platform()?).await
    }

    pub fn priced(platform: &Platform) -> Self {
        Self::new(platform, PhoneCarrier::new(madops_base::seams::declared::phone::carrier_not_set_up("twilio"), &[]))
    }

    pub async fn of_platform(platform: &Platform) -> Result<Self, Error> {
        if PLATFORM.get().is_none() {
            set_platform(platform);
        }
        #[cfg(feature = "harness")]
        if let Some(bridge) = madops_base::harness::bridge(&platform.seams)
            && madops_base::seams::declared::phone::own_carrier(&platform.seams).is_none()
        {
            use madops_base::seams::declared::platform::{RelayProvider, relay_in_settings};
            let (fake, files) = crate::carrier::harness::describe(bridge).await?;
            let carrier = if relay_in_settings(&platform.seams, RelayProvider::Phone) { crate::compose::carrier(platform)? } else { fake };
            return Ok(Self { harness_files: Some(files), ..Self::new(platform, carrier) });
        }
        Ok(Self::new(platform, crate::compose::carrier(platform)?))
    }

    pub fn now(&self) -> i64 {
        self.platform.now()
    }

    pub fn reservations(&self) -> Option<Arc<dyn Reservations>> {
        self.platform.seams.find::<dyn Reservations>()
    }

    pub fn guide_price(&self) -> Option<GuidePrice> {
        match &self.guide {
            Some(guide) => guide.clone(),
            None => self.reservations().and_then(|r| r.guide_price()),
        }
    }

    pub fn pricing(&self) -> Option<Arc<dyn UsagePricing>> {
        self.platform.seams.find::<dyn UsagePricing>()
    }

    pub fn with_prices<T>(&self, read: impl FnOnce(Option<&dyn ReservationRoutes>) -> T) -> T {
        match self.reservations() {
            Some(reservations) => read(reservations.routes()),
            None => read(None),
        }
    }

    pub fn files(&self) -> Option<Arc<dyn FileReads>> {
        #[cfg(feature = "harness")]
        if self.harness_files.as_ref().is_some_and(|files| !files.store) {
            return None;
        }
        self.platform.seams.find::<dyn FileReads>()
    }

    pub fn file_put(&self) -> Option<Arc<dyn FilePut>> {
        #[cfg(feature = "harness")]
        if self.harness_files.as_ref().is_some_and(|files| !files.store) {
            return None;
        }
        self.platform.seams.find::<dyn FilePut>()
    }

    pub fn links(&self) -> Option<GreetingLinks> {
        #[cfg(feature = "harness")]
        if let Some(files) = &self.harness_files {
            return files.links.clone().map(GreetingLinks::Harness);
        }
        self.platform.seams.find::<dyn FileLinks>().map(GreetingLinks::Records)
    }

    pub fn recording_origin(&self) -> String {
        #[cfg(feature = "harness")]
        if self.harness_files.is_some() {
            return "https://files.localhost".to_owned();
        }
        self.platform.settings().map(|s| s.file_origin.clone()).unwrap_or_else(|_| "https://files.localhost".to_owned())
    }

    pub fn script_origin(&self) -> String {
        self.recording_origin()
    }

    pub fn recording_secret(&self) -> String {
        match self.platform.key("recordings") {
            Ok(key) => base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key),
            Err(_) => String::new(),
        }
    }
}

pub fn guide_with(price: Option<&GuidePrice>) -> Option<GuidePrice> {
    match price {
        Some(price) => Some(price.clone()),
        None => platform().ok().and_then(|p| p.seams.find::<dyn Reservations>()).and_then(|r| r.guide_price()),
    }
}

pub fn guided_at(guide: Option<&GuidePrice>, item: &str, units: f64) -> Option<i64> {
    guide.and_then(|price| price(item, units).ok())
}

pub fn guide_fee(deps: &Deps, item: &str) -> Option<i64> {
    priced_at(deps, item, 1.0)
}

pub fn priced_at(deps: &Deps, item: &str, units: f64) -> Option<i64> {
    deps.guide_price().and_then(|price| price(item, units).ok())
}

pub fn priced_by(deps: &Deps) -> impl Fn(&str) -> bool + '_ {
    move |item: &str| priced_at(deps, item, 1.0).is_some()
}

pub async fn shown_to(deps: &Deps, account_id: &str, sub_account_id: Option<&str>, asks: &[(String, f64)], ours: Vec<Option<Value>>) -> Vec<Option<Value>> {
    let (Some(sub), Some(pricing)) = (sub_account_id, deps.pricing()) else { return ours };
    if asks.is_empty() {
        return ours;
    }
    let ask: Vec<ClientUnitsAsk> = asks.iter().map(|(item, units)| ClientUnitsAsk { item: item.clone(), units: *units, units_out: None }).collect();
    match pricing.client(account_id, sub, &ask).await {
        Ok(Some(client)) => client.into_iter().map(|m| m.map(|m| json!({ "amountMicros": m.amount_micros, "currency": m.currency }))).collect(),
        Ok(None) => ours,
        Err(_) => asks.iter().map(|_| None).collect(),
    }
}

pub async fn priced_for(deps: &Deps, account_id: &str, asks: &[(String, f64)]) -> Vec<Option<f64>> {
    if asks.is_empty() {
        return Vec::new();
    }
    let got = match deps.pricing() {
        Some(pricing) => pricing.ours(account_id, &asks.iter().map(|(item, units)| UnitsAsk { item: item.clone(), units: *units }).collect::<Vec<_>>()).await.ok(),
        None => None,
    };
    match got {
        Some(got) => got,
        None => asks.iter().map(|(item, units)| priced_at(deps, item, *units).map(|v| v as f64)).collect(),
    }
}

pub fn offered_price(deps: &Deps, number_type: &str, country: &str, monthly_price_micros: f64) -> Result<f64, Error> {
    match deps.guide_price() {
        Some(guide) => {
            let item = month_item_word(number_type, Some(country), Some(&priced_by(deps)));
            guide(&item, 1.0).map(|v| v as f64).map_err(Error::other)
        }
        None => Ok(monthly_price_micros),
    }
}

pub async fn kept_price(deps: &Deps, account_id: &str, number_type: &str, country: &str, monthly_price_micros: f64) -> f64 {
    let item = month_item_word(number_type, Some(country), Some(&priced_by(deps)));
    if let Some(Some(priced)) = priced_for(deps, account_id, &[(item, 1.0)]).await.first() {
        return *priced;
    }
    offered_price(deps, number_type, country, monthly_price_micros).unwrap_or(monthly_price_micros)
}

pub async fn shown_price(deps: &Deps, account_id: &str, sub_account_id: Option<&str>, number_type: &str, country: &str, monthly_price_micros: f64) -> Result<Option<Value>, Error> {
    let Some(pricing) = deps.pricing() else {
        return Ok(Some(money_f(offered_price(deps, number_type, country, monthly_price_micros)?)));
    };
    let item = month_item_word(number_type, Some(country), Some(&priced_by(deps)));
    let priced = pricing.cost(&UsageAsk { account_id: account_id.to_owned(), sub_account_id: sub_account_id.map(str::to_owned), item: item.clone(), quantity: 1.0, quantity_out: None }).await?;
    let shown = priced.theirs.unwrap_or(priced.ours);
    let ours = json!({ "amountMicros": shown.amount_micros, "currency": shown.currency });
    Ok(shown_to(deps, account_id, sub_account_id, &[(item, 1.0)], vec![Some(ours)]).await.into_iter().next().flatten())
}

pub fn now_iso(deps: &Deps) -> String {
    iso_ms(deps.now())
}

pub fn month_of(deps: &Deps) -> String {
    iso_ms(deps.now()).chars().take(7).collect()
}

pub fn retry_key(ctx: &Ctx) -> Option<String> {
    ctx.operation_id.as_ref().map(|id| format!("operation:{}", operation_token(&ctx.tenant, id)))
}

pub fn ask_of(ctx: &Ctx) -> Option<String> {
    retry_key(ctx)
}

pub fn unanswered(error: &Error) -> Value {
    json!({ "ok": false, "reason": error.to_string(), "unknown": true })
}

#[derive(Clone, Debug)]
pub struct Held {
    pub id: String,
    pub item: String,
}

pub fn held_reservation(ctx: &Ctx) -> Option<Held> {
    match &ctx.reservation {
        Some(HeldReservation::Reserved { id, item, .. }) => Some(Held { id: id.clone(), item: item.clone() }),
        _ => None,
    }
}

fn settled(ctx: &Ctx, held: &Held) -> bool {
    ctx.activity
        .held()
        .events
        .iter()
        .any(|event| event.type_ == USAGE_RECORDED && event.data.get("reservationId").and_then(Value::as_str) == Some(held.id.as_str()))
}

pub fn charge(ctx: &Ctx, key: &str, usage: JsonObject, sub_account_id: Option<String>) -> Result<(), Error> {
    let held = if usage.contains_key("reservationId") { None } else { held_reservation(ctx) };
    let item = usage.get("item").and_then(Value::as_str).map(str::to_owned).or_else(|| held.as_ref().map(|h| h.item.clone()));
    let Some(item) = item else { return Err(Error::other(format!("phone:{key} names no Wallet item"))) };
    let settles = held.as_ref().is_some_and(|h| h.item == item && !settled(ctx, h));
    let mut out = usage;
    out.insert("key".into(), Value::String(format!("phone:{key}")));
    out.insert("item".into(), Value::String(item));
    if settles && let Some(held) = &held {
        out.insert("reservationId".into(), Value::String(held.id.clone()));
    }
    record_usage(&ctx.activity, &Value::Object(out), UsageWhere { sub_account_id, record_kind: None, record_id: None })
}

pub fn release_held(ctx: &Ctx, key: &str) -> Result<(), Error> {
    if let Some(held) = held_reservation(ctx)
        && !settled(ctx, &held)
    {
        let mut usage = JsonObject::new();
        usage.insert("quantity".into(), json!(0));
        return charge(ctx, key, usage, None);
    }
    Ok(())
}

pub struct Here<'a> {
    pub db: &'a Db,
    pub place: Place,
    pub where_: Where,
}

pub fn here(ctx: &Ctx) -> Result<Here<'_>, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let where_ = where_of(&place);
    Ok(Here { db, place, where_ })
}

pub fn account_where(ctx: &Ctx) -> Where {
    Where::new(ctx.tenant.account_id.clone(), None)
}

pub async fn sub_accounts_read(ctx: &Ctx) -> Result<Vec<(String, String)>, Error> {
    let db = db_of(ctx)?;
    let rows = db
        .query("SELECT id, name FROM sub_accounts WHERE account_id = $1 AND deleted_at IS NULL ORDER BY id", madops_base::params![ctx.tenant.account_id.as_str()])
        .await?;
    let ids: Vec<String> = rows.iter().map(|row| row.string("id")).collect();
    let sight = ctx.services.visibility_across(&ids).await?;
    let mut out = Vec::new();
    for row in rows {
        let id = row.string("id");
        if let Some(seen) = sight.get(&id)
            && !sees_nothing(seen)
        {
            out.push((id, row.string("name")));
        }
    }
    Ok(out)
}

pub fn user_of(ctx: &Ctx) -> Option<String> {
    madops_base::record::acting_user(&ctx.tenant)
}

pub fn is_agent(ctx: &Ctx) -> bool {
    let kind = ctx.tenant.principal.kind;
    ctx.not_by_a_person() || kind == PrincipalKind::LiveAiAgent || kind == PrincipalKind::Workflow
}

pub async fn call_tool(ctx: &Ctx, name: &str, input: Value, key: Option<String>) -> Result<CallResult, Error> {
    match key {
        None => ctx.tools().call(name, input).await,
        Some(key) => ctx.tools().call_with(name, input, NestedCallOptions { key: Some(key), ..NestedCallOptions::default() }).await,
    }
}

pub async fn must_call(ctx: &Ctx, name: &str, input: Value, key: Option<String>) -> Result<Value, Error> {
    match call_tool(ctx, name, input, key).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub fn missing_tool(result: &CallResult) -> bool {
    matches!(result, CallResult::Err(error) if error.code == ErrorCode::UnknownTool)
}

pub async fn contact_of(ctx: &Ctx, id: &str) -> Result<Value, Error> {
    match call_tool(ctx, "contacts.get", json!({ "id": id }), None).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Err(not_found().into()),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub const ADDRESSES: &str = "contacts.addresses.get";

pub async fn phone_to_reach(ctx: &Ctx, id: &str) -> Result<Option<String>, Error> {
    match call_tool(ctx, ADDRESSES, json!({ "id": id }), None).await? {
        CallResult::Ok { data, .. } => Ok(data.get("phone").and_then(Value::as_str).map(str::to_owned)),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Err(not_found().into()),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub async fn sees_contact(ctx: &Ctx, id: &str) -> Result<bool, Error> {
    Ok(call_tool(ctx, "contacts.get", json!({ "id": id }), None).await?.ok())
}

fn owner_ids(call: &Value) -> Vec<String> {
    ["userId", "answeredBy"].iter().filter_map(|k| call.get(*k).and_then(Value::as_str).map(str::to_owned)).collect()
}

pub fn takes_part(ctx: &Ctx, call: &Value) -> bool {
    let Some(me) = user_of(ctx) else { return false };
    let on_it = |leg: &Value| leg["userId"] == me.as_str() && matches!(leg["state"].as_str(), Some("ringing" | "connected"));
    call["answeredBy"] == me.as_str() || call["legs"].as_array().is_some_and(|legs| legs.iter().any(on_it))
}

pub async fn sees_call(ctx: &Ctx, call: &Value) -> Result<bool, Error> {
    if takes_part(ctx, call) {
        return Ok(true);
    }
    if let Some(contact_id) = call.get("contactId").and_then(Value::as_str) {
        return sees_contact(ctx, contact_id).await;
    }
    Ok(is_record_visible(&ctx.visibility, &RecordAssignment { id: None, owner_ids: owner_ids(call), follower_ids: Vec::new() }))
}

pub async fn contact_seen_by(ctx: &Ctx, db: &Db, place: &Place, user_id: &str, contact_id: &str, tool: &str) -> Result<Option<RecordVisibility>, Error> {
    let Some(reader) = reader_as(ctx, Principal { kind: PrincipalKind::User, id: user_id.to_owned(), on_behalf_of: None }, tool).await? else { return Ok(None) };
    let found = find_records(db, place, &[contact_id.to_owned()], false).await?.get(contact_id).cloned();
    let Some(found) = found.filter(|f| f.deleted_at.is_none()) else { return Ok(None) };
    Ok(if sees_record(&reader, place, &found).await? { Some(contact_sight(&reader, place).await?) } else { None })
}

pub async fn contact_named(db: &Db, place: &Place, contact_id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
    let named = record_names(db, &place.sub_account_id, &[contact_id.to_owned()], Some(visibility)).await?.get(contact_id).cloned();
    Ok(match named {
        None => None,
        Some(name) if name.is_empty() || name == format!("this {}", kind_spec("contact").word) => None,
        Some(name) => Some(name),
    })
}

pub async fn call_seen_by(ctx: &Ctx, db: &Db, place: &Place, user_id: &str, call: &Value) -> Result<Option<RecordVisibility>, Error> {
    let Some(reader) = reader_as(ctx, Principal { kind: PrincipalKind::User, id: user_id.to_owned(), on_behalf_of: None }, "calls.list").await? else { return Ok(None) };
    if let Some(contact_id) = call.get("contactId").and_then(Value::as_str) {
        return Ok(if contact_seen_by(ctx, db, place, user_id, contact_id, "contacts.get").await?.is_none() { None } else { Some(contact_sight(&reader, place).await?) });
    }
    Ok(if is_record_visible(&reader.visibility, &RecordAssignment { id: None, owner_ids: owner_ids(call), follower_ids: Vec::new() }) { Some(contact_sight(&reader, place).await?) } else { None })
}

pub const HOLDERS: &str = "contacts.holders.find";

pub async fn holder_of_number(ctx: &Ctx, phone: &str) -> Result<Option<String>, Error> {
    match call_tool(ctx, HOLDERS, json!({ "phone": phone }), None).await? {
        CallResult::Ok { data, .. } => Ok(data.get("contactId").and_then(Value::as_str).map(str::to_owned)),
        CallResult::Err(_) => Ok(None),
    }
}

pub struct WithPhone {
    pub id: Option<String>,
    pub nobody: bool,
}

pub async fn contact_with_phone(ctx: &Ctx, phone: &str) -> Result<WithPhone, Error> {
    match call_tool(ctx, "contacts.list", json!({ "filter": { "field": "phone", "op": "is", "value": phone }, "limit": 2 }), None).await? {
        CallResult::Ok { data, .. } => {
            let found = data.get("contacts").and_then(Value::as_array).cloned().unwrap_or_default();
            Ok(WithPhone {
                id: if found.len() == 1 { found[0].get("id").and_then(Value::as_str).map(str::to_owned) } else { None },
                nobody: found.is_empty(),
            })
        }
        CallResult::Err(_) => Ok(WithPhone { id: None, nobody: false }),
    }
}

pub const SENDERS: &str = "conversations.senders.find";

pub async fn sender_contact(ctx: &Ctx, phone: &str) -> Result<Option<String>, Error> {
    match call_tool(ctx, SENDERS, json!({ "phone": phone }), None).await? {
        CallResult::Ok { data, .. } => Ok(data.get("contactId").and_then(Value::as_str).map(str::to_owned)),
        CallResult::Err(_) => Ok(None),
    }
}

pub struct Consent {
    pub allowed: bool,
    pub refusal: Option<String>,
    pub message: String,
}

pub async fn consent_for(ctx: &Ctx, contact_id: Option<&str>, phone: &str, purpose: &str) -> Result<Consent, Error> {
    let mut input = Map::new();
    if let Some(contact_id) = contact_id {
        input.insert("contactId".into(), json!(contact_id));
    }
    input.insert("destination".into(), json!({ "phone": phone }));
    input.insert("channel".into(), json!("call"));
    input.insert("purpose".into(), json!(purpose));
    consent_asked(ctx, Value::Object(input)).await
}

async fn consent_asked(ctx: &Ctx, input: Value) -> Result<Consent, Error> {
    match call_tool(ctx, "consent.check", input, None).await? {
        CallResult::Err(error) => Ok(Consent { allowed: false, refusal: None, message: format!("The consent check could not run ({}), and nothing is dialled without it.", error.message) }),
        CallResult::Ok { data, .. } => Ok(Consent {
            allowed: data.get("allowed") == Some(&Value::Bool(true)),
            refusal: data.get("refusal").and_then(Value::as_str).map(str::to_owned),
            message: data.get("message").and_then(Value::as_str).unwrap_or("").to_owned(),
        }),
    }
}

pub async fn sending_business_of(ctx: &Ctx, place: &Place) -> Result<Option<Value>, Error> {
    let CallResult::Ok { data, .. } = call_tool(ctx, "sending-businesses.list", json!({}), None).await? else { return Ok(None) };
    let listed = data.get("sendingBusinesses").and_then(Value::as_array).cloned().unwrap_or_default();
    let found = listed
        .iter()
        .find(|b| b.get("subAccountIds").and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(place.sub_account_id.as_str()))))
        .or_else(|| listed.first())
        .cloned();
    Ok(found.map(|b| {
        let field = |k: &str| b.get(k).cloned().filter(|v| !v.is_null()).unwrap_or(Value::Null);
        json!({
            "id": b.get("id").cloned().unwrap_or(Value::Null),
            "name": b.get("name").cloned().unwrap_or(Value::Null),
            "taxId": field("taxId"),
            "companyNumber": field("companyNumber"),
            "country": field("country"),
            "postalAddress": field("postalAddress"),
        })
    }))
}

pub fn event(ctx: &Ctx, type_: &str, data: Value, record_id: Option<&str>) {
    let mut input = BusinessEventInput::new(
        type_,
        match data {
            Value::Object(map) => map,
            _ => JsonObject::new(),
        },
    );
    if let Some(id) = record_id {
        input.record_id = Some(id.to_owned());
        input.record_kind = Some(type_.split('.').nth(1).unwrap_or("phone").to_owned());
    }
    ctx.activity.event(input);
}

pub fn e164(value: &str, country: Option<&str>) -> Option<String> {
    normalise_phone(value, Some(country.unwrap_or(DEFAULT_PHONE_COUNTRY)))
}

pub async fn number_at(db: &Db, place: &Place, path: &str, value: &str) -> Result<String, Error> {
    let country = phone_country(db, place).await?;
    match dialable_phone(value, Some(&country)) {
        Some(found) => Ok(found),
        None => Err(invalid(path, format!("{value} is not a valid phone number to call. A number in another country needs its country code, such as +44 7700 900123.")).into()),
    }
}

pub fn caller(from: &str) -> &str {
    if from.bytes().any(|b| b.is_ascii_digit()) { from } else { "anonymous" }
}

pub fn dialable(phone: &str) -> bool {
    dialable_phone(phone, None).as_deref() == Some(phone)
}

pub async fn hold_outside_leg(ctx: &Ctx, number: &str, chosen: bool) -> Result<(), Error> {
    if !chosen {
        madops_base::seams::engine::hold_outside_send_limit(ctx, &[number.to_owned()], None).await?;
    }
    let holder = holder_of_number(ctx, number).await?;
    let mut input = json!({ "destination": { "phone": number }, "channel": "call", "purpose": "marketing", "ownOnly": true });
    if let Some(holder) = holder {
        input["contactId"] = json!(holder);
    }
    let decision = consent_asked(ctx, input).await?;
    if !decision.allowed {
        let message = if decision.message.is_empty() { "The consent check did not allow a call to this number, so it was not dialled.".to_owned() } else { decision.message };
        return Err(ToolError::new(ErrorCode::Forbidden, message).into());
    }
    Ok(())
}

pub(crate) fn kept_ok(ctx: &Ctx, value: Value) -> Result<Value, Error> {
    ctx.activity.keep();
    Ok(value)
}

pub(crate) fn js_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

pub(crate) fn answer_status(answer: &madops_base::seams::declared::phone::ReviewAnswer) -> &'static str {
    use madops_base::seams::declared::phone::ReviewStatus;
    match answer.status {
        ReviewStatus::Pending => "pending",
        ReviewStatus::Approved => "approved",
        ReviewStatus::Rejected => "rejected",
    }
}

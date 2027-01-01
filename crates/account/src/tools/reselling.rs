// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::kit::{cost_known, not_by_a_person};
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, invalid, json_object, kept, not_found, one, rows, util::derived_id};
use madops_base::seams::engine::{DueEvent, EventAt, ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::shared::money::format as money_format;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, Permission, RoleAction, Spends, TakesAway, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use super::text;
use crate::shapes::{account_tool, defaults, id, interval, money};
use crate::store::{LoadOptions, PAYMENT_ACCOUNTS, load, load_client, require_brand, require_selling_currency};
use crate::subscription_pages::{
    HeldSubscription, Page, ProviderRefs, SUBSCRIPTION_CHANGE, SUBSCRIPTION_END, SUBSCRIPTION_PAGE, SUBSCRIPTION_RESUME, Terms, change_at_provider, has_paid_period,
    page_or_refuse, provider_page_on, resume_at_provider,
};
use super::plan_events::sub_account_event;
use super::plans::{Ending, end_or_ask_again};
use crate::plan_changes::kept_unless_recorded;

pub const RESALE_PRICE_KIND: &str = "resale-price";
pub const RESALE_KIND: &str = "resale-subscription";
pub const SUBSCRIPTION_CHANGED: &str = "reselling.subscription.changed";
pub const END_TOOL: &str = "reselling.subscriptions.end";
const END_DUE: &str = "reselling.subscription-end-due";
const CANCEL: &str = "reselling.cancel";
pub const CANCEL_FOR_CLIENT: &str = "reselling.subscriptions.cancel";
const APP_PRODUCT: &str = "app:";
const SEND_TOOL: &str = "reselling.price.send";
const ASKED_AT_ONCE: usize = 20;

fn end_key(id: &str) -> String {
    format!("reselling.subscription-end:{id}")
}

pub fn app_product_key(developer_app_id: &str) -> String {
    format!("app:{developer_app_id}")
}

pub struct Product {
    pub key: &'static str,
    pub title: &'static str,
    our_price_micros: i64,
}

pub const PRODUCTS: [Product; 2] = [
    Product { key: "reputation-ai", title: "AI review replies", our_price_micros: 29_000_000 },
    Product { key: "workflow-ai", title: "AI workflow steps", our_price_micros: 19_000_000 },
];

pub fn our_price(p: &Product, interval: &str) -> Value {
    json!({ "amountMicros": p.our_price_micros * if interval == "year" { 12 } else { 1 }, "currency": "USD" })
}

pub fn product_title(key: &str) -> Option<&'static str> {
    PRODUCTS.iter().find(|p| p.key == key).map(|p| p.title)
}

fn version_of(row: Option<&Row>) -> Option<i64> {
    row.and_then(|r| r.i64("version"))
}

fn place_sub(place: &Place) -> Option<String> {
    (!place.sub_account_id.is_empty()).then(|| place.sub_account_id.clone())
}

#[derive(Clone, Debug)]
struct PriceState {
    product_key: String,
    brand_id: String,
    price: Value,
    interval: String,
    title: Option<String>,
}

impl PriceState {
    fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("productKey".into(), json!(self.product_key));
        out.insert("brandId".into(), json!(self.brand_id));
        out.insert("price".into(), self.price.clone());
        out.insert("interval".into(), json!(self.interval));
        if let Some(title) = &self.title {
            out.insert("title".into(), json!(title));
        }
        Value::Object(out)
    }

    fn from_json(v: &Value) -> Self {
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        Self {
            product_key: text("productKey").unwrap_or_default(),
            brand_id: text("brandId").unwrap_or_default(),
            price: v.get("price").cloned().unwrap_or(Value::Null),
            interval: text("interval").unwrap_or_default(),
            title: text("title"),
        }
    }
}

const PRICE_COLUMNS: &str = "product_key, brand_id, price, interval, title";

fn price_state(row: &Row) -> PriceState {
    PriceState { product_key: row.string("product_key"), brand_id: row.string("brand_id"), price: row.value("price"), interval: row.string("interval"), title: row.str("title") }
}

async fn offered(db: &Db, product_key: &str, brand_id: &str) -> Result<Option<PriceState>, Error> {
    let row = one(
        db,
        &format!("SELECT {PRICE_COLUMNS} FROM resale_prices WHERE account_id = tenancy.account_id() AND product_key = $1 AND brand_id = $2 AND deleted_at IS NULL"),
        &[Param::from(product_key), Param::from(brand_id)],
    )
    .await?;
    Ok(row.as_ref().map(price_state))
}

async fn write_price(db: &Db, id: &str, s: &PriceState) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO resale_prices (account_id, id, product_key, brand_id, price, interval, title) VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6)
     ON CONFLICT (account_id, id) DO UPDATE SET price = EXCLUDED.price, interval = EXCLUDED.interval, title = coalesce(EXCLUDED.title, resale_prices.title), deleted_at = NULL, version = resale_prices.version + 1
     RETURNING version::text AS version",
        &[
            Param::from(id),
            Param::from(s.product_key.as_str()),
            Param::from(s.brand_id.as_str()),
            Param::from(madops_base::json::stringify(&s.price)),
            Param::from(s.interval.as_str()),
            Param::from(s.title.clone()),
        ],
    )
    .await?;
    Ok(version_of(row.as_ref()).unwrap_or(1))
}

pub fn resale_references(id: &str, checkout_id: Option<&str>, provider_subscription_id: Option<&str>) -> ProviderRefs {
    let mut references = vec![json!({ "kind": "subscription", "id": id })];
    if let Some(checkout) = checkout_id {
        references.push(json!({ "kind": "checkout", "id": checkout }));
    }
    ProviderRefs { references, provider_subscription_id: provider_subscription_id.map(str::to_owned) }
}

const SUB_COLUMNS: &str = "r.id, r.sub_account_id, r.product_key, r.checkout_id, r.payment_account_id, r.provider_subscription_id";

async fn send_prices(ctx: &Ctx, db: &Db, offer: &PriceState) -> Result<(), Error> {
    let running = rows(
        db,
        &format!(
            "SELECT {SUB_COLUMNS} FROM resale_subscriptions r JOIN sub_accounts s ON s.id = r.sub_account_id AND s.account_id = r.account_id
      WHERE r.account_id = tenancy.account_id() AND s.brand_id = $2 AND r.product_key = $1 AND r.status IN ('active', 'past-due') ORDER BY r.id FOR UPDATE OF r"
        ),
        &[Param::from(offer.product_key.as_str()), Param::from(offer.brand_id.as_str())],
    )
    .await?;
    let brand_account = if running.iter().any(|s| s.str("payment_account_id").is_none()) { brand_payment_account(ctx, &offer.brand_id).await? } else { None };
    let mut answers = true;
    for (n, sub) in running.iter().enumerate() {
        if answers && n < ASKED_AT_ONCE {
            answers = send_price(ctx, db, sub, brand_account.clone(), offer, 0).await?;
        } else {
            send_later(db, &sub.string("id"), 0, 0).await?;
        }
    }
    Ok(())
}

async fn send_price(ctx: &Ctx, db: &Db, sub: &Row, brand_account: Option<String>, offer: &PriceState, tries: i64) -> Result<bool, Error> {
    let (id, sub_account_id) = (sub.string("id"), sub.string("sub_account_id"));
    let name = offer.title.clone().or_else(|| product_title(&offer.product_key).map(str::to_owned)).unwrap_or_else(|| offer.product_key.clone());
    let client = load_client(db, &sub_account_id, LoadOptions { lock: false, trash: true }).await?;
    let asked = change_at_provider(
        ctx,
        sub.str("payment_account_id").or(brand_account).as_deref(),
        &resale_references(&id, sub.str("checkout_id").as_deref(), sub.str("provider_subscription_id").as_deref()),
        &Terms { name: name.clone(), price: offer.price.clone(), quantity: 1, interval: offer.interval.clone(), from: "renewal", ends_coupon: false, proration_date: None },
        Some(HeldSubscription { kind: RESALE_KIND, id: id.clone(), sub_account_id: Some(sub_account_id.clone()), name: name.clone() }),
    )
    .await;
    if let Err(Error::Tool(error)) = &asked {
        send_later(db, &id, tries + 1, (24 * 60).min(2_i64.pow(tries.clamp(0, 11) as u32))).await?;
        if tries == 0 {
            let price = money_format(super::plans::amount(&offer.price), &super::plans::currency_of(&offer.price));
            let attention = json!({
                "key": price_key(&id), "kind": "reselling", "title": format!("{}'s new price for {name} is not confirmed", client.name),
                "detail": format!("{} We send {price} again until the payment provider confirms it. Until then the old price may still be charged.", error.message),
                "about": { "kind": RESALE_KIND, "id": id }, "right": { "module": "reselling", "action": "manage-settings" },
            });
            ctx.activity.event(sub_account_event("reselling.price-unconfirmed", &sub_account_id, json!({ "subscriptionId": id, "attention": attention })));
        }
        return Ok(error.code == ErrorCode::InvalidInput);
    }
    asked?;
    db.query(
        "UPDATE resale_subscriptions SET next_price = nullif($2::jsonb, price), version = version + 1
      WHERE account_id = tenancy.account_id() AND id = $1 AND next_price IS DISTINCT FROM nullif($2::jsonb, price)",
        &[Param::from(id.as_str()), Param::json(&offer.price)],
    )
    .await?;
    price_settled(ctx, sub);
    Ok(true)
}

fn price_key(id: &str) -> String {
    format!("reselling:price:{id}")
}

fn price_settled(ctx: &Ctx, sub: &Row) {
    let id = sub.string("id");
    ctx.activity.event(sub_account_event("reselling.price-settled", &sub.string("sub_account_id"), json!({ "subscriptionId": id, "attentionResolved": price_key(&id) })));
}

async fn send_later(db: &Db, id: &str, tries: i64, minutes: i64) -> Result<(), Error> {
    db.query("SELECT account_send_resale_price_later($1, $2, $3)", &[Param::from(id), Param::from(tries), Param::from(minutes)]).await?;
    Ok(())
}

async fn send_price_again(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let out = json!({ "id": event.record_id });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, out));
    }
    let sub = one(db, &format!("SELECT {SUB_COLUMNS} FROM resale_subscriptions r WHERE r.account_id = tenancy.account_id() AND r.id = $1 AND r.status <> 'ended' FOR UPDATE"), &[Param::from(event.record_id)]).await?;
    let Some(sub) = sub else { return Ok(kept(&ctx, out)) };
    let client = load_client(db, &sub.string("sub_account_id"), LoadOptions { lock: false, trash: true }).await?;
    match offered(db, &sub.string("product_key"), &client.brand_id).await? {
        Some(offer) => send_price(&ctx, db, &sub, None, &offer, event.data.get("tries").and_then(Value::as_i64).unwrap_or(0)).await.map(|_| ())?,
        None => price_settled(&ctx, &sub),
    }
    Ok(kept_unless_recorded(&ctx, out))
}

fn send_tool() -> Tool {
    account_tool(Tool {
        name: SEND_TOOL,
        title: "Send a resold product's new price again",
        description: "For the platform's timers only: a resold product's new price that the payment provider has not confirmed for a client is sent again, less often each time, until it does. Only then is it shown as the client's next price.",
        input: due_event(),
        output: z::object([("id", id().nullable())]),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        tables: vec!["resale_subscriptions"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Setting the product's price again sends that one."),
        permission: permission("reselling", RoleAction::ManageSettings),
        platform_calls: vec![SUBSCRIPTION_CHANGE],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "reselling.price-send-due", "recordKind": RESALE_KIND, "recordId": EXAMPLE_ID, "data": { "tries": 1 }, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" })],
        handler: handler(send_price_again),
        ..defaults()
    })
}

pub async fn brand_payment_account(ctx: &Ctx, brand_id: &str) -> Result<Option<String>, Error> {
    let listed = ctx.tools().call("brands.list", json!({})).await?.into_result()?;
    let brands = listed.get("brands").and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(brands.iter().find(|b| b.get("id").and_then(Value::as_str) == Some(brand_id)).and_then(|b| b.get("paymentAccountId")).and_then(Value::as_str).map(str::to_owned))
}

pub fn subscription_changed(ctx: &Ctx, id: &str, product_key: &str, status: &str, sub_account_id: &str) {
    let mut event = BusinessEventInput::new(SUBSCRIPTION_CHANGED, json_object(&json!({ "subscriptionId": id, "productKey": product_key, "status": status })));
    event.sub_account = LinePlace::of(Some(sub_account_id.to_owned()));
    event.record_kind = Some(RESALE_KIND.to_owned());
    event.record_id = Some(id.to_owned());
    ctx.activity.event(event);
}

async fn end_at(ctx: &Ctx, db: &Db, id: &str, cancel_at: &str) -> Result<(), Error> {
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some(RESALE_KIND.into()),
            record_id: Some(id.to_owned()),
            data: Some(Map::new()),
            now: Some(ctx.now()),
            tool: Some(END_TOOL.into()),
            ..ScheduledEventInput::new(end_key(id), END_DUE, EventAt::Text(cancel_at.to_owned()))
        },
    )
    .await
}

fn resale_line(id: &str, before: Option<Value>, after: Option<Value>, version_before: Option<i64>, version_after: i64) -> ChangeLine {
    ChangeLine::new(RESALE_KIND, id, before.map(|b| json_object(&b)), after.map(|a| json_object(&a)), version_before, version_after)
}

fn price_line(id: &str, before: Option<Value>, after: Option<Value>, version_before: Option<i64>, version_after: i64) -> ChangeLine {
    let mut line = ChangeLine::new(RESALE_PRICE_KIND, id, before.map(|b| json_object(&b)), after.map(|a| json_object(&a)), version_before, version_after);
    line.sub_account = LinePlace::Account;
    line
}

pub struct ResaleSubscriptionUndo;

#[async_trait]
impl RecordUndoTarget for ResaleSubscriptionUndo {
    fn includes(&self) -> Vec<String> {
        vec![SUBSCRIPTION_RESUME.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT status, version::text AS version FROM resale_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 FOR UPDATE",
            &[Param::from(place_sub(place)), Param::from(id)],
        )
        .await?;
        Ok(row.filter(|r| r.str("status").as_deref() != Some("ended")).and_then(|r| r.i64("version")))
    }

    async fn may_undo(&self, ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
        let row = one(
            db_of(ctx)?,
            "SELECT status, cancel_at FROM resale_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2",
            &[Param::from(place_sub(place)), Param::from(id)],
        )
        .await?;
        if let Some(row) = row {
            if row.str("status").as_deref() == Some("cancelling") && row.ms("cancel_at").is_some_and(|at| at <= ctx.now()) {
                return Err(invalid("entryId", "This resold product has reached the end of the period it was paid for, so its cancel cannot be undone; buy it again instead.").into());
            }
        }
        Ok(())
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let status = state.get("status").and_then(Value::as_str).filter(|s| *s != "cancelling");
        let Some(status) = status else { return Err(invalid("entryId", "Only a cancel of a resold product is undone.").into()) };
        let row = one(
            db,
            "UPDATE resale_subscriptions SET status = $3, cancel_at = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 RETURNING version::text AS version",
            &[Param::from(place_sub(place)), Param::from(id), Param::from(status)],
        )
        .await?;
        Ok(Restored { version: version_of(row.as_ref()).unwrap_or(0), ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, id: &str, _visibility: &madops_base::visibility::RecordVisibility) -> Result<Option<String>, Error> {
        let row = one(
            db,
            "SELECT status FROM resale_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2",
            &[Param::from(place_sub(place)), Param::from(id)],
        )
        .await?;
        let status = row.and_then(|r| r.str("status"));
        Ok(Some(if status.as_deref() == Some("ended") {
            "it has ended, so buying it again starts a new subscription".to_owned()
        } else {
            format!("it is {}", status.unwrap_or_else(|| "gone".to_owned()))
        }))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            if item.was.as_ref().and_then(|w| w.get("status")).and_then(Value::as_str) != Some("cancelling") {
                continue;
            }
            let row = one(
                db,
                "SELECT product_key, status, checkout_id, payment_account_id, provider_subscription_id FROM resale_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2",
                &[Param::from(place_sub(place)), Param::from(item.record_id.as_str())],
            )
            .await?;
            let Some(row) = row else { continue };
            let status = row.string("status");
            if status == "cancelling" || status == "ended" {
                continue;
            }
            cancel_events(db, &end_key(&item.record_id)).await?;
            let refs = resale_references(&item.record_id, row.str("checkout_id").as_deref(), row.str("provider_subscription_id").as_deref());
            let resumed = resume_at_provider(ctx, row.str("payment_account_id").as_deref(), &refs, false).await?.resumed;
            if resumed == Some(false) {
                return Err(invalid("entryId", "The payment provider no longer runs this subscription, so its cancel cannot be taken back; buy the product again instead.").into());
            }
            if let Some(sub) = place_sub(place) {
                subscription_changed(ctx, &item.record_id, &row.string("product_key"), &status, &sub);
            }
        }
        Ok(())
    }
}

pub struct ResalePriceUndo;

#[async_trait]
impl RecordUndoTarget for ResalePriceUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("reselling".to_owned(), RoleAction::ManageSettings))
    }

    fn includes(&self) -> Vec<String> {
        vec![SUBSCRIPTION_CHANGE.to_owned()]
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM resale_prices WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
        Ok(version_of(row.as_ref()))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let row = one(
                db,
                "UPDATE resale_prices SET deleted_at = now(), version = version + 1 WHERE account_id = tenancy.account_id() AND id = $1 RETURNING version::text AS version",
                &[Param::from(id)],
            )
            .await?;
            return Ok(Restored { version: version_of(row.as_ref()).unwrap_or(0), ..Restored::default() });
        }
        Ok(Restored { version: write_price(db, id, &PriceState::from_json(state)).await?, ..Restored::default() })
    }

    async fn after_undo(&self, ctx: &Ctx, _place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let now = one(db, &format!("SELECT {PRICE_COLUMNS} FROM resale_prices WHERE account_id = tenancy.account_id() AND id = $1 AND deleted_at IS NULL"), &[Param::from(item.record_id.as_str())]).await?;
            let Some(now) = now else { continue };
            send_prices(ctx, db, &price_state(&now)).await?;
        }
        Ok(())
    }
}

fn permission(module: &'static str, action: RoleAction) -> Permission {
    Permission { module, action }
}

fn resale_product() -> Schema {
    z::object([
        ("key", z::string()),
        ("title", z::string()),
        ("ourPrice", money().nullable()),
        ("prices", z::array(z::object([("brandId", id()), ("price", money()), ("interval", interval()), ("ourPrice", money().nullable())]))),
        ("clients", z::number().int().nullable()),
        (
            "holders",
            z::array(z::object([
                ("id", id()),
                ("subAccountId", id()),
                ("name", z::string()),
                ("deleted", z::boolean()),
                ("status", z::enumeration(&["pending", "active", "past-due", "cancelling"])),
                ("cancelAt", z::bounded_instant().nullable()),
            ]))
            .nullable(),
        ),
        (
            "subscription",
            z::object([
                ("id", id()),
                ("status", z::enumeration(&["pending", "active", "past-due", "cancelling", "ended"])),
                ("price", money()),
                ("nextPrice", money().nullable()),
                ("cancelAt", z::bounded_instant().nullable()),
            ])
            .nullable(),
        ),
    ])
}

async fn holders(ctx: &Ctx, db: &Db) -> Result<Vec<Row>, Error> {
    rows(
        db,
        "SELECT r.id, r.sub_account_id, r.product_key, r.status, r.cancel_at, s.name, c.deleted_at IS NOT NULL AS deleted
           FROM resale_subscriptions r
           JOIN sub_accounts s ON (s.account_id, s.id) = (r.account_id, r.sub_account_id)
           JOIN client_settings c ON (c.account_id, c.sub_account_id) = (r.account_id, r.sub_account_id)
          WHERE r.account_id = tenancy.account_id() AND r.status <> 'ended' AND ($1::uuid[] IS NULL OR r.sub_account_id = ANY ($1::uuid[]))
          ORDER BY c.deleted_at IS NULL, lower(s.name), r.id",
        &[ctx.visibility.sub_accounts.as_ref().map_or(Param::Null, |ids| Param::array(ids))],
    )
    .await
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub = ctx.tenant.sub_account_id.clone();
    let brand_id = match &sub {
        Some(sub) => Some(load(db, sub).await?.brand_id.clone()),
        None => None,
    };
    let prices = rows(
        db,
        "SELECT product_key, brand_id, price, interval FROM resale_prices WHERE account_id = tenancy.account_id() AND deleted_at IS NULL AND ($1::uuid IS NULL OR brand_id = $1) ORDER BY brand_id",
        &[Param::from(brand_id)],
    )
    .await?;
    let subs = match &sub {
        None => Vec::new(),
        Some(sub) => {
            rows(
                db,
                "SELECT id, product_key, status, price, next_price, cancel_at FROM resale_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() ORDER BY status = 'ended', created_at DESC",
                &[Param::from(sub.as_str())],
            )
            .await?
        }
    };
    let apps = rows(
        db,
        "SELECT DISTINCT ON (product_key) product_key, title FROM resale_prices
          WHERE account_id = tenancy.account_id() AND starts_with(product_key, $1) AND title IS NOT NULL
          ORDER BY product_key, deleted_at IS NOT NULL, deleted_at DESC",
        &[Param::from(APP_PRODUCT)],
    )
    .await?;
    let mut catalogue: Vec<(String, String, Value)> = PRODUCTS.iter().map(|p| (p.key.to_owned(), p.title.to_owned(), our_price(p, "month"))).collect();
    catalogue.extend(apps.iter().map(|a| (a.string("product_key"), a.string("title"), Value::Null)));
    let held = if sub.is_some() { Vec::new() } else { holders(&ctx, db).await? };
    let offered = |key: &str| {
        let priced = prices.iter().any(|x| x.string("product_key") == key);
        if sub.is_none() {
            return priced || !key.starts_with(APP_PRODUCT) || held.iter().any(|h| h.string("product_key") == key);
        }
        priced || subs.iter().any(|s| s.string("product_key") == key)
    };
    let products: Vec<Value> = catalogue
        .iter()
        .filter(|(key, _, _)| offered(key))
        .map(|(key, title, ours)| {
            let own = subs.iter().find(|s| s.string("product_key") == *key);
            let holders: Vec<&Row> = held.iter().filter(|h| h.string("product_key") == *key).collect();
            let ours_for = |every: &str| PRODUCTS.iter().find(|p| p.key == *key && sub.is_none()).map(|p| our_price(p, every));
            json!({
                "key": key,
                "title": title,
                "ourPrice": if sub.is_none() { ours.clone() } else { Value::Null },
                "clients": if sub.is_none() { json!(holders.iter().map(|h| h.string("sub_account_id")).collect::<HashSet<_>>().len()) } else { Value::Null },
                "holders": if sub.is_none() { json!(holders.iter().map(|h| json!({
                    "id": h.string("id"),
                    "subAccountId": h.string("sub_account_id"),
                    "name": h.string("name"),
                    "deleted": h.bool("deleted") == Some(true),
                    "status": h.string("status"),
                    "cancelAt": h.str("cancel_at"),
                })).collect::<Vec<_>>()) } else { Value::Null },
                "prices": prices.iter().filter(|x| x.string("product_key") == *key).map(|x| json!({ "brandId": x.string("brand_id"), "price": x.value("price"), "interval": x.string("interval"), "ourPrice": ours_for(&x.string("interval")) })).collect::<Vec<_>>(),
                "subscription": own.map_or(Value::Null, |own| json!({
                    "id": own.string("id"),
                    "status": own.string("status"),
                    "price": own.value("price"),
                    "nextPrice": own.value("next_price"),
                    "cancelAt": own.str("cancel_at"),
                })),
            })
        })
        .collect();
    Ok(json!({ "products": products }))
}

fn list_tool() -> Tool {
    account_tool(Tool {
        name: "reselling.products.list",
        for_agencies: true,
        title: "List the products an Account can resell",
        description: "Each product we sell that the Account may resell, with our price to the Account for a month, and each marketplace app it resells, with the Account's price per Brand, our price for the same month or year beside it, how many Sub-accounts hold it (clients), and which (holders), also one in the trash that it still charges (deleted). From a Sub-account session: only its own Brand's offer and price, never ours, and its own subscription, also to a product no longer offered.",
        input: z::object([]),
        output: z::object([("products", z::array(resale_product()))]),
        scope: ToolScope::Either,
        principals: PRINCIPALS.to_vec(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: permission("reselling", RoleAction::View),
        examples: vec![json!({})],
        handler: handler(list),
        ..defaults()
    })
}

async fn price_before(db: &Db, product_key: &str, brand_id: &str, with_title: bool) -> Result<Option<Row>, Error> {
    let columns = if with_title { "id, price, interval, title, version::text AS version" } else { "id, price, interval, version::text AS version" };
    one(
        db,
        &format!("SELECT {columns} FROM resale_prices WHERE account_id = tenancy.account_id() AND product_key = $1 AND brand_id = $2 AND deleted_at IS NULL FOR UPDATE"),
        &[Param::from(product_key), Param::from(brand_id)],
    )
    .await
}

async fn set_price(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let product_key = text(&input, "productKey").unwrap_or_default().to_owned();
    let Some(product) = PRODUCTS.iter().find(|p| p.key == product_key) else {
        let keys: Vec<&str> = PRODUCTS.iter().map(|p| p.key).collect();
        return Err(invalid("productKey", format!("{product_key} is not a product we sell, so it cannot be resold. Products that can be resold: {}.", keys.join(", "))).into());
    };
    let price = input.get("price").cloned().unwrap_or(Value::Null);
    if super::plans::amount(&price) < 0 {
        return Err(invalid("price.amountMicros", "A price cannot be negative.").into());
    }
    let db = db_of(&ctx)?;
    let brand_id = text(&input, "brandId").unwrap_or_default().to_owned();
    require_brand(&ctx, &brand_id, "brandId").await?;
    require_selling_currency(&ctx, &brand_id, &super::plans::currency_of(&price), "price.currency").await?;
    let before = price_before(db, &product_key, &brand_id, false).await?;
    let interval_ = text(&input, "interval").unwrap_or("month").to_owned();
    let next = PriceState { product_key: product_key.clone(), brand_id: brand_id.clone(), price: price.clone(), interval: interval_.clone(), title: None };
    if !before.as_ref().is_some_and(|b| same_value(&b.value("price"), &price) && b.string("interval") == interval_) {
        let id = before.as_ref().map(|b| b.string("id")).unwrap_or_else(|| derived_id(&["resale-price", &ctx.tenant.account_id, &product_key, &brand_id]));
        let version = write_price(db, &id, &next).await?;
        let before_state = before.as_ref().map(|b| json!({ "productKey": product_key, "brandId": brand_id, "price": b.value("price"), "interval": b.string("interval") }));
        ctx.activity.change(price_line(&id, before_state, Some(next.to_json()), before.as_ref().and_then(|b| b.i64("version")), version));
    }
    send_prices(&ctx, db, &next).await?;
    let mut out = next.to_json();
    out["ourPrice"] = our_price(product, &next.interval);
    Ok(kept_unless_recorded(&ctx, out))
}

fn price_tool() -> Tool {
    account_tool(Tool {
        name: "reselling.price.set",
        for_agencies: true,
        title: "Set the Account's price for a resold product",
        description: "The Account's price for a product it resells, per Brand, by the month or the year. For each month or year a client pays, the Account pays our price (ourPrice in the answer); a year costs twelve of our monthly prices. A change applies from each client's next billing period, which the payment provider that runs their subscriptions charges from then. A client whose provider does not confirm it keeps the old price as shown, is named in Needs attention, and is sent the new one again until it does. Wallet top-ups cannot be resold.",
        input: z::object([("productKey", z::string()), ("brandId", id()), ("price", money()), ("interval", interval().default("month"))]),
        output: z::object([("productKey", z::string()), ("brandId", id()), ("price", money()), ("interval", interval()), ("ourPrice", money())]),
        tables: vec!["resale_prices", "resale_subscriptions"],
        action_class: ActionClass::Reversible,
        permission: permission("reselling", RoleAction::ManageSettings),
        includes: vec![PAYMENT_ACCOUNTS, SUBSCRIPTION_CHANGE],
        examples: vec![json!({ "productKey": "reputation-ai", "brandId": EXAMPLE_ID, "price": { "amountMicros": 59_000_000, "currency": "USD" }, "interval": "month" })],
        handler: handler(set_price),
        ..defaults()
    })
}

async fn set_app(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let price = input.get("price").cloned().unwrap_or(Value::Null);
    if super::plans::amount(&price) < 0 {
        return Err(invalid("price.amountMicros", "A price cannot be negative.").into());
    }
    let db = db_of(&ctx)?;
    let product_key = app_product_key(text(&input, "developerAppId").unwrap_or_default());
    let stop = input.get("stop") == Some(&Value::Bool(true));
    let brand_id = text(&input, "brandId").unwrap_or_default().to_owned();
    let interval_ = text(&input, "interval").unwrap_or_default().to_owned();
    let title = text(&input, "title").unwrap_or_default().to_owned();
    require_brand(&ctx, &brand_id, "brandId").await?;
    if !stop {
        require_selling_currency(&ctx, &brand_id, &super::plans::currency_of(&price), "price.currency").await?;
    }
    let before = price_before(db, &product_key, &brand_id, true).await?;
    let out = json!({ "productKey": product_key, "brandId": brand_id, "price": price, "interval": interval_, "reselling": !stop });
    let state_of = |row: &Row| PriceState { product_key: product_key.clone(), brand_id: brand_id.clone(), price: row.value("price"), interval: row.string("interval"), title: row.str("title") };
    if stop {
        let Some(before) = before else { return Ok(kept(&ctx, out)) };
        let gone = one(
            db,
            "UPDATE resale_prices SET deleted_at = now(), version = version + 1 WHERE account_id = tenancy.account_id() AND id = $1 RETURNING version::text AS version",
            &[Param::from(before.string("id"))],
        )
        .await?;
        let before_version = before.i64("version").unwrap_or(0);
        ctx.activity.change(price_line(&before.string("id"), Some(state_of(&before).to_json()), None, Some(before_version), version_of(gone.as_ref()).unwrap_or(before_version)));
        stop_in_brand(&ctx, db, &product_key, &brand_id).await?;
        return Ok(out);
    }
    let next = PriceState { product_key: product_key.clone(), brand_id: brand_id.clone(), price: price.clone(), interval: interval_.clone(), title: Some(title.clone()) };
    if !before.as_ref().is_some_and(|b| same_value(&b.value("price"), &price) && b.string("interval") == interval_ && b.str("title").as_deref() == Some(title.as_str())) {
        let id = before.as_ref().map(|b| b.string("id")).unwrap_or_else(|| derived_id(&["resale-price", &ctx.tenant.account_id, &product_key, &brand_id]));
        let version = write_price(db, &id, &next).await?;
        ctx.activity.change(price_line(&id, before.as_ref().map(|b| state_of(b).to_json()), Some(next.to_json()), before.as_ref().and_then(|b| b.i64("version")), version));
    }
    send_prices(&ctx, db, &next).await?;
    Ok(kept_unless_recorded(&ctx, out))
}

fn app_tool() -> Tool {
    account_tool(Tool {
        name: "reselling.apps.set",
        for_agencies: true,
        title: "Offer or stop a resold marketplace app",
        description: "Only as part of marketplace.resale.set: offers a marketplace app to the Account's clients in a Brand as the resold product app:<developer app id>, at the Account's price, each month or year, or stops offering it there. A price change applies from each client's next billing period. Stopping takes it out of the Brand's offer: a client who bought it keeps it until its paid period ends; one not paid yet ends at once.",
        input: z::object([
            ("developerAppId", id()),
            ("title", z::string().trim().min(1).max(200)),
            ("brandId", id()),
            ("price", money()),
            ("interval", interval()),
            ("stop", z::boolean().optional()),
        ]),
        output: z::object([("productKey", z::string()), ("brandId", id()), ("price", money()), ("interval", interval()), ("reselling", z::boolean())]),
        tables: vec!["resale_prices", "resale_subscriptions"],
        action_class: ActionClass::Reversible,
        permission: permission("reselling", RoleAction::ManageSettings),
        includes: vec![PAYMENT_ACCOUNTS, SUBSCRIPTION_CHANGE, SUBSCRIPTION_END, CANCEL],
        nested_in: Some(vec!["marketplace.resale.set"]),
        examples: vec![json!({ "developerAppId": EXAMPLE_ID, "title": "Calendar sync", "brandId": EXAMPLE_ID, "price": { "amountMicros": 10_000_000, "currency": "USD" }, "interval": "month" })],
        handler: handler(set_app),
        ..defaults()
    })
}

async fn end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let none = json!({ "id": event.record_id, "ended": false });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none));
    }
    let (Some(record_id), Some(sub)) = (event.record_id.clone(), ctx.tenant.sub_account_id.clone()) else { return Ok(kept(&ctx, none)) };
    let client = load_client(db, &sub, LoadOptions { lock: true, trash: true }).await?;
    let row = one(
        db,
        "SELECT product_key, status, cancel_at, version::text AS version FROM resale_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 FOR UPDATE",
        &[Param::from(client.id.as_str()), Param::from(record_id.as_str())],
    )
    .await?;
    let Some(row) = row.filter(|r| r.str("status").as_deref() == Some("cancelling")) else { return Ok(kept(&ctx, none)) };
    let (Some(cancel_at), Some(cancel_ms)) = (row.str("cancel_at"), row.ms("cancel_at")) else { return Ok(kept(&ctx, none)) };
    if cancel_ms > ctx.now() {
        end_at(&ctx, db, &record_id, &cancel_at).await?;
        return Ok(kept(&ctx, none));
    }
    let written = one(
        db,
        "UPDATE resale_subscriptions SET status = 'ended', version = version + 1 WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 RETURNING version::text AS version",
        &[Param::from(client.id.as_str()), Param::from(record_id.as_str())],
    )
    .await?;
    let before_version = row.i64("version").unwrap_or(0);
    ctx.activity.change(resale_line(
        &record_id,
        Some(json!({ "status": row.string("status") })),
        Some(json!({ "status": "ended", "cancelAt": cancel_at })),
        Some(before_version),
        version_of(written.as_ref()).unwrap_or(before_version),
    ));
    subscription_changed(&ctx, &record_id, &row.string("product_key"), "ended", &client.id);
    Ok(json!({ "id": record_id, "ended": true }))
}

fn end_tool() -> Tool {
    account_tool(Tool {
        name: END_TOOL,
        title: "End a cancelled resold product",
        description: "For the platform's timers only: at the end of the period a cancelled resold product was paid for, ends its subscription, so the product switches off in its Sub-account (a resold app is uninstalled there).",
        input: due_event(),
        output: z::object([("id", id().nullable()), ("ended", z::boolean())]),
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        tables: vec!["resale_subscriptions"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Buying the product again starts a new subscription."),
        permission: permission("reselling", RoleAction::ManageSettings),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": END_DUE, "recordKind": RESALE_KIND, "recordId": EXAMPLE_ID, "data": {}, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" })],
        handler: handler(end),
        ..defaults()
    })
}

async fn subscribe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(sub) = ctx.tenant.sub_account_id.clone() else { return Err(not_found().into()) };
    let client = load(db, &sub).await?;
    let product_key = text(&input, "productKey").unwrap_or_default().to_owned();
    let offered = one(
        db,
        "SELECT price, interval, title FROM resale_prices WHERE account_id = tenancy.account_id() AND product_key = $1 AND brand_id = $2 AND deleted_at IS NULL",
        &[Param::from(product_key.as_str()), Param::from(client.brand_id.as_str())],
    )
    .await?;
    let Some(offered) = offered else { return Err(invalid("productKey", format!("{product_key} is not resold by the Account.")).into()) };
    let price = offered.value("price");
    if not_by_a_person(&ctx) && ctx.cost_estimate.as_ref().map_or(0, |c| c.amount_micros) < super::plans::amount(&price) {
        return Err(cost_known(CostEstimate { amount_micros: super::plans::amount(&price), currency: super::plans::currency_of(&price), description: format!("{product_key}, each month") }));
    }
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?.into_result()?;
    let checkout_id = uuid::Uuid::new_v4().to_string();
    let host = theme.get("appHost").and_then(Value::as_str).unwrap_or_default().to_owned();
    let id = new_id();
    let name = offered.str("title").or_else(|| product_title(&product_key).map(str::to_owned)).unwrap_or_else(|| product_key.clone());
    let page = provider_page_on(
        &ctx,
        &Page {
            payment_account_id: None,
            reference: json!({ "kind": "checkout", "id": checkout_id }),
            name,
            price: price.clone(),
            quantity: 1,
            interval: offered.string("interval"),
            trial_days: 0,
            setup_fee: None,
            first_charge_at: None,
            coupon: None,
            email: None,
            return_url: format!("https://{host}/"),
            fixed_reference: false,
        },
    )
    .await?;
    db.query(
        "INSERT INTO resale_subscriptions (sub_account_id, account_id, id, product_key, status, price, checkout_id, payment_account_id) VALUES ($1, tenancy.account_id(), $2, $3, 'pending', $4, $5, $6)",
        &[
            Param::from(sub.as_str()),
            Param::from(id.as_str()),
            Param::from(product_key.as_str()),
            Param::from(madops_base::json::stringify(&price)),
            Param::from(checkout_id.as_str()),
            Param::from(page.payment_account_id.clone()),
        ],
    )
    .await?;
    ctx.activity.change(resale_line(&id, None, Some(json!({ "productKey": product_key, "status": "pending", "price": price })), None, 1));
    let url = page_or_refuse(&ctx, page.url, page.payment_account_id.as_deref())?;
    Ok(json!({ "id": id, "productKey": product_key, "status": "pending", "price": price, "checkoutId": checkout_id, "checkoutUrl": url }))
}

fn subscribe_tool() -> Tool {
    account_tool(Tool {
        name: "reselling.subscribe",
        for_agencies: true,
        title: "Buy a resold product",
        description: "A Sub-account's Admin buys a product the Account resells, paying the Account through its Brand's Payment account's checkout. The product switches on once the provider reports the payment.",
        input: z::object([("productKey", z::string())]),
        output: z::object([
            ("id", id()),
            ("productKey", z::string()),
            ("status", z::enumeration(&["pending", "active"])),
            ("price", money()),
            ("checkoutId", z::string()),
            ("checkoutUrl", madops_base::bearer::bearer_text(z::url())),
        ]),
        not_shown_once: vec!["checkoutUrl"],
        scope: ToolScope::SubAccount,
        tables: vec!["resale_subscriptions"],
        action_class: ActionClass::Compensatable,
        spends: Some(Spends {
            estimate: Arc::new(|_, _| CostEstimate { amount_micros: 0, currency: "USD".to_owned(), description: "A resold product's price, paid through a checkout.".to_owned() }),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        permission: permission("reselling", RoleAction::ManageSettings),
        includes: vec!["brands.theme.get", SUBSCRIPTION_PAGE],
        examples: vec![json!({ "productKey": "reputation-ai" })],
        handler: handler(subscribe),
        ..defaults()
    })
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let Some(sub) = ctx.tenant.sub_account_id.clone() else { return Err(not_found().into()) };
    let id = text(&input, "id").unwrap_or_default().to_owned();
    let row = one(
        db,
        "SELECT product_key, status, current_period_end, cancel_at, checkout_id, payment_account_id, provider_subscription_id, version::text AS version FROM resale_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 FOR UPDATE",
        &[Param::from(sub.as_str()), Param::from(id.as_str())],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let was = row.string("status");
    if was == "ended" {
        return Ok(kept(&ctx, json!({ "id": id, "status": was, "cancelAt": row.str("cancel_at") })));
    }
    let product_key = row.string("product_key");
    let paid = has_paid_period(&was, row.str("current_period_end").as_deref(), ctx.now());
    let refs = resale_references(&id, row.str("checkout_id").as_deref(), row.str("provider_subscription_id").as_deref());
    let client = load(db, &sub).await?;
    let end = Ending { kind: RESALE_KIND, id: &id, client: &client.name };
    let said = end_or_ask_again(&ctx, &end, row.str("payment_account_id").as_deref(), &refs, paid).await?;
    if was == "cancelling" {
        return Ok(kept_unless_recorded(&ctx, json!({ "id": id, "status": was, "cancelAt": row.str("cancel_at") })));
    }
    let at = said.or_else(|| row.str("current_period_end")).filter(|_| paid);
    let status = if at.is_some() { "cancelling" } else { "ended" };
    let updated = one(
        db,
        "UPDATE resale_subscriptions SET status = $3, cancel_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 RETURNING version::text AS version",
        &[Param::from(sub.as_str()), Param::from(id.as_str()), Param::from(status), Param::from(at.clone())],
    )
    .await?;
    ctx.activity.change(resale_line(&id, Some(json!({ "status": was })), Some(json!({ "status": status, "cancelAt": at })), row.i64("version"), version_of(updated.as_ref()).unwrap_or(0)));
    if let Some(at) = &at {
        end_at(&ctx, db, &id, at).await?;
    }
    subscription_changed(&ctx, &id, &product_key, status, &sub);
    Ok(json!({ "id": id, "status": status, "cancelAt": at }))
}

fn cancel_tool() -> Tool {
    account_tool(Tool {
        name: CANCEL,
        title: "Cancel a resold product",
        description: "Cancels a Sub-account's resold product at the end of its billing period; one not paid yet ends now. Undone before that end, it renews as before, at the payment provider that runs it too.",
        input: z::object([("id", id())]),
        output: z::object([("id", id()), ("status", z::enumeration(&["cancelling", "ended"])), ("cancelAt", z::bounded_instant().nullable())]),
        scope: ToolScope::SubAccount,
        tables: vec!["resale_subscriptions"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: permission("reselling", RoleAction::ManageSettings),
        includes: vec![SUBSCRIPTION_END],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(cancel),
        ..defaults()
    })
}

async fn cancel_for_client(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let Some(held) = holders(&ctx, db).await?.into_iter().find(|h| h.string("id") == id) else { return Err(not_found().into()) };
    let sub = held.string("sub_account_id");
    if held.bool("deleted") != Some(true) {
        let options = NestedCallOptions { sub_account_id: Some(sub), key: Some(id.to_owned()), ..NestedCallOptions::default() };
        return Ok(ctx.tools().call_with(CANCEL, json!({ "id": id }), options).await?.into_result()?);
    }
    if held.string("status") == "cancelling" {
        return Ok(kept(&ctx, json!({ "id": id, "status": "cancelling", "cancelAt": held.str("cancel_at") })));
    }
    let client = load_client(db, &sub, LoadOptions { lock: true, trash: true }).await?;
    end_in_trash(&ctx, db, &client.brand_id, &sub, id).await?;
    Ok(json!({ "id": id, "status": "ended", "cancelAt": iso_ms(ctx.now()) }))
}

fn cancel_for_client_tool() -> Tool {
    account_tool(Tool {
        name: CANCEL_FOR_CLIENT,
        for_agencies: true,
        title: "Cancel a resold product for a Sub-account",
        description: "Cancels the resold product one of the Account's Sub-accounts holds, by the id reselling.products.list gives in holders: at the end of its billing period, or now when it is not paid yet. For a Sub-account in the trash it ends now, and nothing more is charged.",
        scope: ToolScope::Account,
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Buying the product again starts a new subscription."),
        includes: vec![CANCEL, SUBSCRIPTION_END],
        handler: handler(cancel_for_client),
        ..cancel_tool()
    })
}

pub async fn running_products(db: &Db, sub_account_id: Option<&str>) -> Result<Vec<(String, Vec<String>)>, Error> {
    let running = rows(
        db,
        "SELECT s.name, c.deleted_at IS NOT NULL AS deleted, r.product_key,
                (SELECT p.title FROM resale_prices p WHERE p.account_id = r.account_id AND p.product_key = r.product_key AND p.title IS NOT NULL ORDER BY p.deleted_at IS NOT NULL, p.deleted_at DESC LIMIT 1) AS title
           FROM resale_subscriptions r JOIN sub_accounts s ON s.id = r.sub_account_id AND s.account_id = r.account_id
           JOIN client_settings c ON (c.account_id, c.sub_account_id) = (r.account_id, r.sub_account_id)
          WHERE r.account_id = tenancy.account_id() AND ($1::uuid IS NULL OR r.sub_account_id = $1) AND r.status IN ('pending', 'active', 'past-due')
          ORDER BY s.name, r.sub_account_id, r.product_key",
        &[Param::from(sub_account_id.map(str::to_owned))],
    )
    .await?;
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for r in &running {
        let (name, key) = (format!("{}{}", r.string("name"), if r.bool("deleted") == Some(true) { " (deleted)" } else { "" }), r.string("product_key"));
        let title = r.str("title").or_else(|| product_title(&key).map(str::to_owned)).unwrap_or(key);
        match out.last_mut() {
            Some((last, titles)) if *last == name => titles.push(title),
            _ => out.push((name, vec![title])),
        }
    }
    Ok(out)
}

async fn stop_in_brand(ctx: &Ctx, db: &Db, product_key: &str, brand_id: &str) -> Result<(), Error> {
    let running = rows(
        db,
        "SELECT r.sub_account_id, r.id, tenancy.sub_account_live(r.account_id, r.sub_account_id) AS live
       FROM resale_subscriptions r JOIN sub_accounts s ON s.id = r.sub_account_id AND s.account_id = r.account_id
      WHERE r.account_id = tenancy.account_id() AND s.brand_id = $2 AND r.product_key = $1 AND r.status IN ('pending', 'active', 'past-due')
      ORDER BY r.sub_account_id, r.id",
        &[Param::from(product_key), Param::from(brand_id)],
    )
    .await?;
    for found in &running {
        let sub_account_id = found.string("sub_account_id");
        let id = found.string("id");
        if found.bool("live") != Some(true) {
            end_in_trash(ctx, db, brand_id, &sub_account_id, &id).await?;
            continue;
        }
        let options = NestedCallOptions { sub_account_id: Some(sub_account_id), key: Some(id.clone()), ..NestedCallOptions::default() };
        ctx.tools().call_with(CANCEL, json!({ "id": id }), options).await?.into_result()?;
    }
    Ok(())
}

pub async fn end_before_purge(ctx: &Ctx) -> Result<Vec<String>, Error> {
    let ended = one(db_of(ctx)?, "SELECT account_end_sold_before_purge()::text[] AS ids", &[]).await?.map(|r| r.value("ids"));
    let ids: Vec<String> = ended.and_then(|ids| serde_json::from_value(ids).ok()).unwrap_or_default();
    if !ids.is_empty() {
        ctx.activity.event(BusinessEventInput::new("clients.ended-before-purge", json_object(&json!({ "subAccountIds": ids }))));
    }
    Ok(ids)
}

async fn end_in_trash(ctx: &Ctx, db: &Db, brand_id: &str, sub_account_id: &str, id: &str) -> Result<(), Error> {
    let client = load_client(db, sub_account_id, LoadOptions { lock: true, trash: true }).await?;
    let row = one(
        db,
        "SELECT product_key, status, checkout_id, payment_account_id, provider_subscription_id, version::text AS version FROM resale_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 FOR UPDATE",
        &[Param::from(client.id.as_str()), Param::from(id)],
    )
    .await?;
    let Some(row) = row else { return Ok(()) };
    let status = row.string("status");
    if status == "ended" || status == "cancelling" {
        return Ok(());
    }
    let at = iso_ms(ctx.now());
    let updated = one(
        db,
        "UPDATE resale_subscriptions SET status = 'ended', cancel_at = $3, version = version + 1 WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 RETURNING version::text AS version",
        &[Param::from(client.id.as_str()), Param::from(id), Param::from(at.as_str())],
    )
    .await?;
    let before_version = row.i64("version").unwrap_or(0);
    let mut line = resale_line(id, Some(json!({ "status": status })), Some(json!({ "status": "ended", "cancelAt": at })), Some(before_version), version_of(updated.as_ref()).unwrap_or(before_version));
    line.sub_account = LinePlace::of(Some(client.id.clone()));
    ctx.activity.change(line);
    let payment_account_id = match row.str("payment_account_id") {
        Some(p) => Some(p),
        None => brand_payment_account(ctx, brand_id).await?,
    };
    if let Some(payment_account_id) = payment_account_id {
        let refs = resale_references(id, row.str("checkout_id").as_deref(), row.str("provider_subscription_id").as_deref());
        end_or_ask_again(ctx, &Ending { kind: RESALE_KIND, id, client: &client.name }, Some(&payment_account_id), &refs, false).await?;
    }
    subscription_changed(ctx, id, &row.string("product_key"), "ended", &client.id);
    Ok(())
}

pub fn tools() -> Vec<Tool> {
    vec![list_tool(), price_tool(), send_tool(), app_tool(), subscribe_tool(), cancel_tool(), cancel_for_client_tool(), end_tool()]
}

pub fn register(module: Module) -> Module {
    module
        .keyed::<dyn RecordUndoTarget>(RESALE_PRICE_KIND, Arc::new(ResalePriceUndo))
        .keyed::<dyn RecordUndoTarget>(RESALE_KIND, Arc::new(ResaleSubscriptionUndo))
}

pub fn provide(_platform: &Platform) {}

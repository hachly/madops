// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::ops::{Deref, DerefMut};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::{iso_ms, same_value};
use madops_base::record::access::{holds_owner_role, role_of};
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{Place, TRASH_DAYS, account_zone, db_of, forbidden, invalid, json_object, kept, not_found, one, rows};
use madops_base::roles::allows;
use madops_base::shared::wall_clock::{add_days, date_of};
use madops_base::tenant::{TenantContext, acting_user_of};
use madops_base::tool::RoleAction;
use madops_base::visibility::RecordVisibility;
use serde_json::{Map, Value, json};

use crate::limits::{OwnLimits, limits_of};

pub const CLIENT_KIND: &str = "client";
pub const ACCOUNT_KIND: &str = "account";

pub const DAY_MS: i64 = 86_400_000;
pub const PURGE_DAYS: i64 = 30;

pub type IdMap<V> = IndexMap<String, V>;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ClientContact {
    pub phone: Option<String>,
    pub website: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
}

impl ClientContact {
    pub fn to_json(&self) -> Value {
        json!({ "phone": self.phone, "website": self.website, "email": self.email, "name": self.name })
    }
}

fn text_of(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(other) => Some(madops_base::json::stringify(other)),
    }
}

pub fn contact_of(stored: &Value) -> ClientContact {
    ClientContact { phone: text_of(stored.get("phone")), website: text_of(stored.get("website")), email: text_of(stored.get("email")), name: text_of(stored.get("name")) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClientState {
    pub name: String,
    pub brand_id: String,
    pub time_zone: String,
    pub country: Option<String>,
    pub currency: String,
    pub address: Value,
    pub contact: ClientContact,
    pub limits: OwnLimits,
    pub logo_file_id: Option<String>,
    pub client_plan_id: Option<String>,
    pub tags: Vec<String>,
    pub locked: Vec<String>,
    pub features: Map<String, Value>,
    pub paused_at: Option<String>,
    pub deleted_at: Option<String>,
}

impl ClientState {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "brandId": self.brand_id,
            "timeZone": self.time_zone,
            "country": self.country,
            "currency": self.currency,
            "address": self.address,
            "contact": self.contact.to_json(),
            "limits": self.limits.to_json(),
            "logoFileId": self.logo_file_id,
            "clientPlanId": self.client_plan_id,
            "tags": self.tags,
            "locked": self.locked,
            "features": Value::Object(self.features.clone()),
            "pausedAt": self.paused_at,
            "deletedAt": self.deleted_at,
        })
    }

    pub fn from_json(v: &Value) -> Self {
        let strings = |key: &str| -> Vec<String> { v.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default() };
        Self {
            name: text_of(v.get("name")).unwrap_or_default(),
            brand_id: text_of(v.get("brandId")).unwrap_or_default(),
            time_zone: text_of(v.get("timeZone")).unwrap_or_default(),
            country: text_of(v.get("country")),
            currency: text_of(v.get("currency")).unwrap_or_default(),
            address: v.get("address").cloned().unwrap_or(Value::Null),
            contact: contact_of(v.get("contact").unwrap_or(&Value::Null)),
            limits: limits_of(v.get("limits").unwrap_or(&Value::Null)),
            logo_file_id: text_of(v.get("logoFileId")),
            client_plan_id: text_of(v.get("clientPlanId")),
            tags: strings("tags"),
            locked: strings("locked"),
            features: v.get("features").and_then(Value::as_object).cloned().unwrap_or_default(),
            paused_at: text_of(v.get("pausedAt")),
            deleted_at: text_of(v.get("deletedAt")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClientRow {
    pub operating_business: bool,
    pub id: String,
    pub version: i64,
    pub created_at: String,
    pub stored: bool,
    pub state: ClientState,
}

impl Deref for ClientRow {
    type Target = ClientState;
    fn deref(&self) -> &ClientState {
        &self.state
    }
}

impl DerefMut for ClientRow {
    fn deref_mut(&mut self) -> &mut ClientState {
        &mut self.state
    }
}

fn opt_string(r: &Row, column: &str) -> Option<String> {
    r.str(column)
}

fn string_list(value: Value) -> Vec<String> {
    value.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

pub fn to_client(r: &Row) -> ClientRow {
    let version = r.str("version");
    let contact = r.value("contact");
    ClientRow {
        operating_business: r.bool("operating_business").unwrap_or(false),
        id: r.string("id"),
        version: version.as_deref().and_then(|v| v.parse().ok()).unwrap_or(0),
        created_at: r.string("created_at"),
        stored: version.is_some(),
        state: ClientState {
            name: r.string("name"),
            brand_id: r.string("brand_id"),
            time_zone: opt_string(r, "time_zone").unwrap_or_else(|| "UTC".to_owned()),
            country: opt_string(r, "country"),
            currency: opt_string(r, "currency").unwrap_or_else(|| "USD".to_owned()),
            address: r.value("address"),
            contact: contact_of(&contact),
            limits: OwnLimits { users: r.i64("users_limit"), contacts: r.i64("contacts_limit") },
            logo_file_id: opt_string(r, "logo_file_id"),
            client_plan_id: opt_string(r, "client_plan_id"),
            tags: string_list(r.value("tags")),
            locked: string_list(r.value("locked")),
            features: r.value("features").as_object().cloned().unwrap_or_default(),
            paused_at: opt_string(r, "paused_at"),
            deleted_at: opt_string(r, "deleted_at"),
        },
    }
}

const OPERATING_BUSINESS: &str = "s.id = (SELECT a.operating_business_id FROM accounts a WHERE a.id = (SELECT tenancy.account_id())) AS operating_business";

fn client_by_id() -> String {
    format!(
        "SELECT {OPERATING_BUSINESS}, s.id, s.name, s.brand_id, s.created_at, c.time_zone, c.country, c.currency, c.address, c.contact, c.users_limit, c.contacts_limit, c.logo_file_id, c.tags,
       c.locked, c.features, c.paused_at, coalesce(c.deleted_at, s.deleted_at) AS deleted_at, c.version::text AS version, p.client_plan_id
  FROM sub_accounts s LEFT JOIN client_settings c ON c.sub_account_id = s.id AND c.account_id = s.account_id
  LEFT JOIN (SELECT client_plan_id FROM plan_subscriptions
              WHERE account_id = tenancy.account_id() AND sub_account_id = $1 AND status <> 'ended'
              ORDER BY created_at DESC LIMIT 1) p ON true
 WHERE s.account_id = tenancy.account_id() AND s.id = $1 AND s.purged_at IS NULL"
    )
}

pub async fn find_clients(db: &Db, ids: &[String]) -> Result<IdMap<ClientRow>, Error> {
    Ok(all_clients(db, ClientOrder::Id, Some(ids)).await?.into_iter().map(|c| (c.id.clone(), c)).collect())
}

pub fn client_in<'a>(found: &'a IdMap<ClientRow>, id: &str) -> Option<&'a ClientRow> {
    found.get(id)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClientOrder {
    Name,
    Id,
}

pub fn unique(ids: &[String]) -> Vec<String> {
    ids.iter().cloned().collect::<IndexSet<_>>().into_iter().collect()
}

pub async fn all_clients(db: &Db, order: ClientOrder, ids: Option<&[String]>) -> Result<Vec<ClientRow>, Error> {
    let only = if ids.is_none() { "" } else { " AND s.id = ANY ($1::uuid[])" };
    let args: Vec<Param> = match ids {
        None => Vec::new(),
        Some(ids) => vec![Param::array(&unique(ids))],
    };
    let subs = rows(
        db,
        &format!(
            "SELECT {OPERATING_BUSINESS}, s.id, s.name, s.brand_id, s.created_at FROM sub_accounts s WHERE s.account_id = (SELECT tenancy.account_id()){only} ORDER BY {}s.id",
            if order == ClientOrder::Name { "lower(s.name), " } else { "" }
        ),
        &args,
    )
    .await?;
    if subs.is_empty() {
        return Ok(Vec::new());
    }
    let settings: BTreeMap<String, Row> = rows(
        db,
        &format!(
            "SELECT c.sub_account_id AS id, c.time_zone, c.country, c.currency, c.address, c.contact, c.users_limit, c.contacts_limit, c.logo_file_id, c.tags, c.locked, c.features, c.paused_at, c.deleted_at,
                c.version::text AS version
           FROM client_settings c WHERE c.account_id = (SELECT tenancy.account_id()){}",
            only.replacen("s.id", "c.sub_account_id", 1)
        ),
        &args,
    )
    .await?
    .into_iter()
    .map(|r| (r.string("id"), r))
    .collect();
    let plans: BTreeMap<String, String> = rows(
        db,
        &format!(
            "SELECT DISTINCT ON (p.sub_account_id) p.sub_account_id AS id, p.client_plan_id FROM plan_subscriptions p
          WHERE p.account_id = (SELECT tenancy.account_id()) AND p.status <> 'ended'{}
          ORDER BY p.sub_account_id, p.created_at DESC",
            only.replacen("s.id", "p.sub_account_id", 1)
        ),
        &args,
    )
    .await?
    .into_iter()
    .map(|r| (r.string("id"), r.string("client_plan_id")))
    .collect();
    Ok(subs
        .iter()
        .map(|s| {
            let id = s.string("id");
            let c = settings.get(&id);
            let field = |name: &str| c.map_or(Value::Null, |c| c.value(name));
            let version = c.and_then(|c| c.str("version"));
            ClientRow {
                operating_business: s.bool("operating_business").unwrap_or(false),
                id: id.clone(),
                version: version.as_deref().and_then(|v| v.parse().ok()).unwrap_or(0),
                created_at: s.string("created_at"),
                stored: version.is_some(),
                state: ClientState {
                    name: s.string("name"),
                    brand_id: s.string("brand_id"),
                    time_zone: field("time_zone").as_str().map_or_else(|| "UTC".to_owned(), str::to_owned),
                    country: field("country").as_str().map(str::to_owned),
                    currency: field("currency").as_str().map_or_else(|| "USD".to_owned(), str::to_owned),
                    address: field("address"),
                    contact: contact_of(&field("contact")),
                    limits: OwnLimits { users: field("users_limit").as_i64(), contacts: field("contacts_limit").as_i64() },
                    logo_file_id: field("logo_file_id").as_str().map(str::to_owned),
                    client_plan_id: plans.get(&id).cloned(),
                    tags: string_list(field("tags")),
                    locked: string_list(field("locked")),
                    features: field("features").as_object().cloned().unwrap_or_default(),
                    paused_at: field("paused_at").as_str().map(str::to_owned),
                    deleted_at: field("deleted_at").as_str().map(str::to_owned),
                },
            }
        })
        .collect())
}

#[derive(Clone, Copy, Default)]
pub struct LoadOptions {
    pub lock: bool,
    pub trash: bool,
}

pub async fn load_client(db: &Db, id: &str, options: LoadOptions) -> Result<ClientRow, Error> {
    if options.lock {
        let exists = one(db, "SELECT 1 FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
        if exists.is_none() {
            return Err(not_found().into());
        }
        db.query("INSERT INTO client_settings (sub_account_id, account_id) VALUES ($1, tenancy.account_id()) ON CONFLICT DO NOTHING", &[Param::from(id)]).await?;
        db.query("SELECT 1 FROM client_settings WHERE sub_account_id = $1 AND account_id = tenancy.account_id() FOR UPDATE", &[Param::from(id)]).await?;
    }
    let Some(found) = one(db, &client_by_id(), &[Param::from(id)]).await? else { return Err(not_found().into()) };
    let client = to_client(&found);
    if client.deleted_at.is_some() && !options.trash {
        return Err(not_found().into());
    }
    Ok(client)
}

pub async fn past_restoring(db: &Db, id: &str) -> Result<bool, Error> {
    let sql = format!("SELECT deleted_at <= clock_timestamp() - interval '{TRASH_DAYS} days' AS past FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1");
    Ok(one(db, &sql, &[Param::from(id)]).await?.and_then(|r| r.bool("past")) == Some(true))
}

pub async fn load(db: &Db, id: &str) -> Result<ClientRow, Error> {
    load_client(db, id, LoadOptions::default()).await
}

pub fn state_of(c: &ClientState) -> ClientState {
    let mut locked = c.locked.clone();
    locked.sort_by(|a, b| madops_base::json::js_cmp(a, b));
    ClientState { contact: c.contact.clone(), limits: c.limits.clone(), locked, ..c.clone() }
}

pub fn client_out(c: &ClientRow) -> Value {
    json!({
        "id": c.id,
        "name": c.name,
        "brandId": c.brand_id,
        "timeZone": c.time_zone,
        "country": c.country,
        "currency": c.currency,
        "clientPlanId": c.client_plan_id,
        "tags": c.tags,
        "pausedAt": c.paused_at,
        "deletedAt": c.deleted_at,
        "createdAt": c.created_at,
    })
}

pub async fn write_client(db: &Db, id: &str, s: &ClientState) -> Result<i64, Error> {
    db.query("UPDATE sub_accounts SET name = $2 WHERE account_id = tenancy.account_id() AND id = $1 AND name IS DISTINCT FROM $2", &[Param::from(id), Param::from(s.name.as_str())]).await?;
    db.query("SELECT account_set_client_brand($1, $2)", &[Param::from(id), Param::from(s.brand_id.as_str())]).await?;
    db.query("SELECT account_set_client_locked($1, $2::text[])", &[Param::from(id), Param::array(&s.locked)]).await?;
    db.query("SELECT account_set_client_features($1, $2::jsonb)", &[Param::from(id), Param::json(&Value::Object(s.features.clone()))]).await?;
    let limits = &s.limits;
    db.query("SELECT account_set_client_limits($1, $2::integer, $3::integer)", &[Param::from(id), Param::from(limits.users), Param::from(limits.contacts)]).await?;
    db.query("SELECT account_set_paused($1, $2)", &[Param::from(id), Param::from(s.paused_at.is_some())]).await?;
    db.query("SELECT account_trash_sub_account($1, $2)", &[Param::from(id), Param::from(s.deleted_at.is_some())]).await?;
    let row = one(
        db,
        "UPDATE client_settings SET time_zone = $2, country = $3, currency = $4, address = $5, logo_file_id = $6, tags = $7,
            paused_at = $8, contact = $9, version = version + 1
      WHERE sub_account_id = $1 AND account_id = tenancy.account_id() RETURNING version::text AS version",
        &[
            Param::from(id),
            Param::from(s.time_zone.as_str()),
            Param::from(s.country.clone()),
            Param::from(s.currency.as_str()),
            if s.address.is_null() { Param::Null } else { Param::json(&s.address) },
            Param::from(s.logo_file_id.clone()),
            Param::array(&s.tags),
            Param::from(s.paused_at.clone()),
            Param::json(&s.contact.to_json()),
        ],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    Ok(row.i64("version").unwrap_or(0))
}

pub fn log_client(ctx: &Ctx, id: &str, before: Option<(&ClientState, i64)>, after: (Option<&ClientState>, i64), in_scope: bool) {
    let sub = if in_scope && ctx.tenant.sub_account_id.is_none() {
        Some(id.to_owned())
    } else if ctx.tenant.sub_account_id.as_deref() == Some(id) {
        Some(id.to_owned())
    } else {
        None
    };
    let mut line = ChangeLine::new(CLIENT_KIND, id, before.map(|(s, _)| json_object(&s.to_json())), after.0.map(|s| json_object(&s.to_json())), before.map(|(_, v)| v), after.1);
    line.sub_account = LinePlace::of(sub);
    ctx.activity.change(line);
}

pub const CLIENT_CREATED: &str = "clients.created";

pub fn event(type_: &str, sub_account_id: Option<&str>, record: Option<(&str, &str)>, data: Value) -> BusinessEventInput {
    let mut e = BusinessEventInput::new(type_, json_object(&data));
    e.sub_account = LinePlace::of(sub_account_id.map(str::to_owned));
    if let Some((kind, id)) = record {
        e.record_kind = Some(kind.to_owned());
        e.record_id = Some(id.to_owned());
    }
    e
}

pub fn raise_client_created(ctx: &Ctx, id: &str) {
    ctx.activity.event(event(CLIENT_CREATED, Some(id), Some((CLIENT_KIND, id)), json!({ "subAccountId": id })));
}

pub const CLIENT_ZONE_CHANGED: &str = "clients.time-zone.changed";

pub fn raise_zone_changed(ctx: &Ctx, id: &str, before: Option<&str>, after: Option<&str>) {
    if before == after {
        return;
    }
    ctx.activity.event(event(CLIENT_ZONE_CHANGED, Some(id), Some((CLIENT_KIND, id)), json!({ "subAccountId": id })));
}

pub fn same(a: &Value, b: &Value) -> bool {
    same_value(a, b)
}

pub fn same_state(a: &ClientState, b: &ClientState) -> bool {
    same(&state_of(a).to_json(), &state_of(b).to_json())
}

pub fn refuse_own_business(client: &ClientRow) -> Result<(), Error> {
    if client.operating_business { Err(invalid("id", "The agency’s own business stays active with its Account.").into()) } else { Ok(()) }
}

pub async fn change_client<F>(ctx: &Ctx, db: &Db, id: &str, change: F, trash: bool) -> Result<ClientRow, Error>
where
    F: FnOnce(&ClientRow) -> Result<ClientState, Error>,
{
    let before = load_client(db, id, LoadOptions { lock: true, trash }).await?;
    let next = change(&before)?;
    if next.paused_at.is_some() || next.deleted_at.is_some() {
        refuse_own_business(&before)?;
    }
    if same_state(&before, &next) {
        return Ok(kept(ctx, before));
    }
    let version = write_client(db, id, &next).await?;
    log_client(ctx, id, Some((&state_of(&before), before.version)), (Some(&state_of(&next)), version), true);
    raise_zone_changed(ctx, id, Some(&before.time_zone), Some(&next.time_zone));
    Ok(ClientRow { version, state: next, ..before })
}

pub const BOOKINGS_CHECK: &str = "calendars.bookings.clashes.check";
pub const BOOKINGS_FREED: &str = "calendars.bookings.clashes.recheck-elsewhere";

fn was_in_trash(state: Option<&Value>) -> bool {
    matches!(state.and_then(|s| s.get("deletedAt")), Some(Value::String(_)))
}

pub const BILLING_ROOM: &str = "billing.room.check";
pub const MONEY_HELD: [&str; 4] = ["payments.money-held.get", "calendars.money-held.get", "memberships.money-held.get", "opportunities.money-held.get"];
pub const WALLET_READ: &str = "wallet.get";

pub fn at(sub_account_id: Option<&str>) -> NestedCallOptions {
    NestedCallOptions { sub_account_id: sub_account_id.map(str::to_owned), ..NestedCallOptions::default() }
}

pub async fn call(ctx: &Ctx, tool: &str, input: Value, options: NestedCallOptions) -> Result<CallResult, Error> {
    ctx.tools().call_with(tool, input, options).await
}

pub async fn require_nothing_priced(ctx: &Ctx, id: &str, currency: &str, path: &str) -> Result<(), Error> {
    let place = if ctx.tenant.sub_account_id.as_deref() == Some(id) { None } else { Some(id) };
    for tool in MONEY_HELD {
        match call(ctx, tool, json!({}), at(place)).await? {
            CallResult::Err(error) if error.code == ErrorCode::UnknownTool => continue,
            CallResult::Err(error) => return Err(error.into()),
            CallResult::Ok { data, .. } => {
                if madops_base::js::truthy(data.get("held").unwrap_or(&Value::Null)) {
                    return Err(invalid(path, format!("This business already has prices, invoices or payments in {currency}, so its currency stays {currency}.")).into());
                }
            }
        }
    }
    match call(ctx, WALLET_READ, json!({}), at(place)).await? {
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(()),
        CallResult::Err(error) => Err(error.into()),
        CallResult::Ok { data, .. } => {
            if !matches!(data.get("subAccountWallet"), Some(Value::Null)) {
                return Err(invalid(path, format!("This business has its own Wallet in {currency}, so its currency stays {currency}.")).into());
            }
            Ok(())
        }
    }
}

pub struct ClientUndo;

#[async_trait]
impl RecordUndoTarget for ClientUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("clients".to_owned(), RoleAction::Edit))
    }

    fn includes(&self) -> Vec<String> {
        let mut out = vec![BOOKINGS_CHECK.to_owned(), BOOKINGS_FREED.to_owned(), BILLING_ROOM.to_owned()];
        out.extend(MONEY_HELD.iter().map(|s| (*s).to_owned()));
        out.push(WALLET_READ.to_owned());
        out
    }

    async fn may_undo(&self, ctx: &Ctx, _place: &Place, id: &str) -> Result<(), Error> {
        let live = one(db_of(ctx)?, "SELECT tenancy.sub_account_live(tenancy.account_id(), $1::uuid) AS live", &[Param::from(id)]).await?;
        if live.and_then(|r| r.bool("live")) == Some(true) {
            call(ctx, BOOKINGS_FREED, json!({}), NestedCallOptions { sub_account_id: Some(id.to_owned()), key: Some(format!("bookings-freed:{id}")), ..NestedCallOptions::default() }).await?;
        }
        Ok(())
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM client_settings WHERE sub_account_id = $1 AND account_id = tenancy.account_id() FOR UPDATE", &[Param::from(id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = load_client(db, id, LoadOptions { lock: true, trash: true }).await?;
        if matches!(state.get("deletedAt"), Some(Value::Null)) && past_restoring(db, id).await? {
            return Err(invalid("entryId", format!("More than {TRASH_DAYS} days have passed since {} was deleted, so it cannot be restored.", now.name)).into());
        }
        let at = iso_ms(database_now(db).await?);
        let next = if state.is_null() {
            ClientState { deleted_at: now.deleted_at.clone().or_else(|| Some(at.clone())), paused_at: now.paused_at.clone().or_else(|| Some(at.clone())), ..state_of(&now) }
        } else {
            ClientState::from_json(state)
        };
        let paused_now = now.paused_at.is_some() || now.deleted_at.is_some();
        let next_live = !state.is_null() && matches!(state.get("pausedAt"), Some(Value::Null)) && matches!(state.get("deletedAt"), Some(Value::Null));
        if let Some(ctx) = ctx {
            if paused_now && next_live {
                require_plan_room(ctx, "entryId").await?;
            }
        }
        Ok(Restored { version: write_client(db, id, &next).await?, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, _place: &Place, id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let found = one(db, "SELECT name FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(id)]).await?;
        Ok(Some(match found {
            Some(row) => format!("the Sub-account is named {}", row.string("name")),
            None => "the Sub-account is gone".to_owned(),
        }))
    }

    async fn after_undo(&self, ctx: &Ctx, _place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let id = &item.record_id;
            let now = one(db, "SELECT brand_id, deleted_at FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(id.as_str())]).await?;
            let Some(now) = now else { continue };
            if !now.value("deleted_at").is_null() {
                continue;
            }
            let after = load(db, id).await?;
            let was = item.was.as_ref();
            let was_zone = was.and_then(|w| w.get("timeZone")).and_then(Value::as_str);
            raise_zone_changed(ctx, id, was_zone, Some(&after.time_zone));
            if let Some(was_currency) = was.and_then(|w| w.get("currency")).and_then(Value::as_str) {
                if was_currency != after.currency {
                    require_nothing_priced(ctx, id, was_currency, "entryId").await?;
                }
            }
            if was_in_trash(was) {
                call(ctx, BOOKINGS_CHECK, json!({ "restored": true }), NestedCallOptions { sub_account_id: Some(id.clone()), key: Some(format!("bookings-check:{id}")), ..NestedCallOptions::default() }).await?;
            }
            let brand = now.string("brand_id");
            if was.and_then(|w| w.get("brandId")).and_then(Value::as_str) == Some(brand.as_str()) {
                continue;
            }
            require_brand(ctx, &brand, "entryId").await?;
        }
        Ok(())
    }
}

const NO_SUB_ACCOUNT: &str = "00000000-0000-0000-0000-000000000000";

pub fn acting_user(tenant: &TenantContext) -> Option<String> {
    acting_user_of(&tenant.principal).map(str::to_owned)
}

pub async fn may_do(ctx: &Ctx, db: &Db, module: &str, action: RoleAction) -> Result<bool, Error> {
    let Some(user_id) = acting_user(&ctx.tenant) else { return Ok(false) };
    let place = Place::new(ctx.tenant.sub_account_id.clone().unwrap_or_else(|| NO_SUB_ACCOUNT.to_owned()), ctx.tenant.account_id.clone());
    let role = role_of(db, &place, &user_id).await?;
    Ok(role.is_some_and(|role| allows(&role, module, action)))
}

pub async fn is_owner(db: &Db, tenant: &TenantContext) -> Result<bool, Error> {
    holds_owner_role(db, tenant, None).await
}

pub async fn is_sub_account_owner(db: &Db, tenant: &TenantContext) -> Result<bool, Error> {
    match &tenant.sub_account_id {
        None => Ok(false),
        Some(sub) => holds_owner_role(db, tenant, Some(sub)).await,
    }
}

pub async fn require_room_for_sub_account(ctx: &Ctx, path: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let kind = one(db, "SELECT kind FROM accounts WHERE id = tenancy.account_id()", &[]).await?.and_then(|r| r.str("kind"));
    if kind.as_deref() == Some("single-business") {
        let held = one(db, "SELECT held FROM tenancy.sub_account_counts()", &[]).await?.and_then(|r| r.i64("held")).unwrap_or(0);
        if held >= 1 {
            return Err(invalid(path, "A single business holds one Sub-account. Switch the Account to an agency to add another.").into());
        }
    }
    require_room(ctx, path).await
}

pub async fn require_room(ctx: &Ctx, path: &str) -> Result<(), Error> {
    refuse_full(no_room(ctx).await?, path)
}

pub async fn require_plan_room(ctx: &Ctx, path: &str) -> Result<(), Error> {
    refuse_full(plan_full(ctx).await?, path)
}

fn refuse_full(full: Option<String>, path: &str) -> Result<(), Error> {
    full.map_or(Ok(()), |message| Err(invalid(path, message).into()))
}

pub async fn no_room(ctx: &Ctx) -> Result<Option<String>, Error> {
    if let Some(full) = plan_full(ctx).await? {
        return Ok(Some(full));
    }
    let reserved = one(db_of(ctx)?, "SELECT account_free_client_reserved() AS reserved", &[]).await?.and_then(|r| r.bool("reserved")) == Some(true);
    Ok(reserved.then(|| "Free includes the agency’s own business. Choose a paid Plan to add a client.".to_owned()))
}

async fn plan_full(ctx: &Ctx) -> Result<Option<String>, Error> {
    match ctx.tools().call(BILLING_ROOM, json!({})).await? {
        CallResult::Err(error) if error.code == ErrorCode::NotFound || error.code == ErrorCode::UnknownTool => Ok(None),
        CallResult::Err(error) => Err(error.into()),
        CallResult::Ok { data, .. } if madops_base::js::truthy(data.get("ok").unwrap_or(&Value::Null)) => Ok(None),
        CallResult::Ok { data, .. } => Ok(Some(data.get("message").and_then(Value::as_str).unwrap_or("The Account's Plan has no room for another Sub-account.").to_owned())),
    }
}

pub async fn require_owner(db: &Db, tenant: &TenantContext, what: &str) -> Result<(), Error> {
    if !is_owner(db, tenant).await? {
        return Err(forbidden(format!("Only an Owner of the Account can {what}, whatever their Role allows."), None).into());
    }
    Ok(())
}

#[derive(Clone, Default)]
pub struct Attention {
    pub count: i64,
    pub reason: Option<String>,
}

const QUIET_DAYS: i64 = 14;

pub async fn attention_by_client(ctx: &Ctx, clients: &[&ClientRow]) -> Result<BTreeMap<String, Attention>, Error> {
    let mut out: BTreeMap<String, Attention> = BTreeMap::new();
    if ctx.tenant.sub_account_id.is_some() {
        return Ok(out);
    }
    let listed = ctx.tools().call("needs-attention.list", json!({ "wholeAccount": true })).await?;
    let items = listed.data().and_then(|d| d.get("items")).and_then(Value::as_array).cloned().unwrap_or_default();
    for item in items {
        if let Some(sub) = item.get("subAccountId").and_then(Value::as_str) {
            let here = out.entry(sub.to_owned()).or_default();
            here.count += 1;
            here.reason = here.reason.take().or_else(|| item.get("title").and_then(Value::as_str).map(str::to_owned));
        }
    }
    let running: Vec<String> = clients.iter().filter(|c| c.deleted_at.is_none() && c.paused_at.is_none() && !out.contains_key(&c.id)).map(|c| c.id.clone()).collect();
    let zone = account_zone(db_of(ctx)?, &ctx.tenant.account_id).await?;
    let today = date_of(ctx.now(), &zone).into_string();
    let day = |back: i64| add_days(&today, -back).into_string();
    let contacts = async |from: String, to: String| crate::tools::home::figures_by_client(ctx, crate::tools::home::NEW_CONTACTS, &running, &zone, &from, &to).await;
    let before = contacts(day(2 * QUIET_DAYS), day(QUIET_DAYS + 1)).await?;
    if !before.is_empty() {
        let lately = contacts(day(QUIET_DAYS), today.clone()).await?;
        let some = |found: &HashMap<String, Value>, id: &str| found.get(id).and_then(|r| r["value"].as_f64()).unwrap_or(0.0) > 0.0;
        for id in running.iter().filter(|id| some(&before, id) && !some(&lately, id)) {
            out.insert(id.clone(), Attention { count: 0, reason: Some(format!("No new Contacts in {QUIET_DAYS} days")) });
        }
    }
    Ok(out)
}

pub fn require_account_scope(ctx: &Ctx, what: Option<&str>) -> Result<(), ToolError> {
    if ctx.tenant.sub_account_id.is_some() {
        let what = what.unwrap_or("This is managed from the Account");
        return Err(forbidden(format!("{what}, not from a Sub-account; switch to the Account to do it."), None));
    }
    Ok(())
}

pub async fn account_name(db: &Db) -> Result<String, Error> {
    let row = one(db, "SELECT name FROM accounts WHERE id = tenancy.account_id()", &[]).await?;
    Ok(row.and_then(|r| r.str("name")).unwrap_or_else(|| "the Account".to_owned()))
}

pub async fn brands_of(ctx: &Ctx) -> Result<Vec<Value>, Error> {
    let listed = ctx.tools().call("brands.list", json!({})).await?.into_result()?;
    Ok(listed.get("brands").and_then(Value::as_array).cloned().unwrap_or_default())
}

pub async fn require_brand(ctx: &Ctx, brand_id: &str, path: &str) -> Result<(), Error> {
    if !brands_of(ctx).await?.iter().any(|b| b.get("id").and_then(Value::as_str) == Some(brand_id)) {
        return Err(invalid(path, "That is not a Brand of this Account.").into());
    }
    Ok(())
}

pub const PAYMENT_ACCOUNTS: &str = "payments.accounts.list";

pub async fn require_selling_currency(ctx: &Ctx, brand_id: &str, currency: &str, path: &str) -> Result<(), Error> {
    let brands = brands_of(ctx).await?;
    let Some(brand) = brands.iter().find(|b| b.get("id").and_then(Value::as_str) == Some(brand_id)) else { return Ok(()) };
    let Some(payment_account) = brand.get("paymentAccountId").and_then(Value::as_str) else { return Ok(()) };
    let accounts = match ctx.tools().call(PAYMENT_ACCOUNTS, json!({})).await? {
        CallResult::Err(error) if error.code == ErrorCode::NotFound || error.code == ErrorCode::UnknownTool => return Ok(()),
        CallResult::Err(error) => return Err(error.into()),
        CallResult::Ok { data, .. } => data,
    };
    let account = accounts.get("accounts").and_then(Value::as_array).and_then(|a| a.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(payment_account)).cloned());
    let Some(currencies) = account.as_ref().and_then(|a| a.get("currencies")).and_then(Value::as_array) else { return Ok(()) };
    let currencies: Vec<String> = currencies.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect();
    if currencies.iter().any(|c| c == currency) {
        return Ok(());
    }
    let name = brand.get("name").and_then(Value::as_str).unwrap_or_default();
    Err(invalid(
        path,
        if currencies.is_empty() {
            format!("{name}'s Payment account takes no payments now, so nothing can be priced for it. Reconnect it, or choose another for the Brand.")
        } else {
            format!(
                "{name}'s Payment account takes {}, not {currency}. Price it in one of those, or choose a Payment account for the Brand that takes {currency}.",
                currencies.join(", ")
            )
        },
    )
    .into())
}

pub async fn default_brand(db: &Db) -> Result<String, Error> {
    let found = one(db, "SELECT id FROM brands WHERE account_id = tenancy.account_id() ORDER BY is_default DESC, created_at LIMIT 1", &[]).await?;
    match found {
        Some(row) => Ok(row.string("id")),
        None => Err(invalid("brandId", "The Account has no Brand yet; add one first.").into()),
    }
}

pub async fn last_staff_sign_ins(db: &Db) -> Result<BTreeMap<String, String>, Error> {
    let found = rows(
        db,
        "SELECT r.sub_account_id AS id, max(u.signed_in_at) AS at FROM user_reach r
       JOIN users u ON u.account_id = r.account_id AND u.id = r.user_id
      WHERE r.account_id = (SELECT tenancy.account_id()) AND u.reach = 'chosen' AND u.signed_in_at IS NOT NULL
      GROUP BY r.sub_account_id",
        &[],
    )
    .await?;
    Ok(found.into_iter().map(|r| (r.string("id"), r.string("at"))).collect())
}

pub const BILLING_STATES: [&str; 7] = ["past-due", "awaiting-payment", "paused", "cancelling", "trialing", "active", "none"];

#[derive(Clone, Debug, PartialEq)]
pub struct LiveSubscription {
    pub status: String,
    pub client_plan_id: String,
    pub plan_name: String,
    pub next_charge_at: Option<String>,
    pub next_charge: Option<Value>,
}

pub async fn live_subscriptions(db: &Db) -> Result<BTreeMap<String, LiveSubscription>, Error> {
    let found = rows(
        db,
        "SELECT DISTINCT ON (p.sub_account_id) p.sub_account_id AS id, p.client_plan_id, cp.name, p.status, p.price, p.override_price, p.current_period_end, p.cancel_at
       FROM plan_subscriptions p JOIN client_plans cp ON cp.account_id = p.account_id AND cp.id = p.client_plan_id
      WHERE p.account_id = (SELECT tenancy.account_id()) AND p.status <> 'ended'
      ORDER BY p.sub_account_id, p.created_at DESC",
        &[],
    )
    .await?;
    Ok(found
        .into_iter()
        .map(|r| {
            let status = r.string("status");
            let renews = (status == "active" || status == "trialing") && r.value("cancel_at").is_null() && !r.value("current_period_end").is_null();
            let override_price = r.value("override_price");
            (
                r.string("id"),
                LiveSubscription {
                    status,
                    client_plan_id: r.string("client_plan_id"),
                    plan_name: r.string("name"),
                    next_charge_at: if renews { r.str("current_period_end") } else { None },
                    next_charge: if renews { Some(if override_price.is_null() { r.value("price") } else { override_price }) } else { None },
                },
            )
        })
        .collect())
}

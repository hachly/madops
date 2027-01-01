// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};

use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::kit::{COPY_OVERRIDE, linked_copy, override_copy_edited};
use madops_base::record::running_ads::{self, Whose};
use madops_base::record::{ACCOUNT_CURRENCY, EXAMPLE_ID, TRASH_DAYS, call_reach, csv::to_csv, db_of, forbidden, invalid, json_object, kept, list_param, not_found, one, rows};
use madops_base::seams::copying::setting_id;
use madops_base::seams::engine::due_event;
use madops_base::shared::ai::{AI_FEATURES, AI_FEATURES_SWITCHED, ai_switch_key};
use madops_base::shared::phone_zones::address_time_zone;
use madops_base::shared::wall_clock::{is_named_time_zone, time_zone};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, ToolScope, UndoRule, handler};
use madops_base::words::right_in_words;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use super::accounts::{GIVE_UP_NUMBERS, give_up_numbers};
use super::reselling::{CANCEL_FOR_CLIENT, end_before_purge, running_products};
use super::{given, parse_int, text, texts, unique};
use crate::limits::{NO_LIMITS, OwnLimits, applied_plan, client_limits, contacts_of, limits_in_force, plan_limits, seat_use, thousands};
use crate::plan_changes::kept_unless_recorded;
use crate::plan_store::{PlanRow, RUNNING_SUBSCRIPTION, load_plan, log_plan, plan_state, write_plan};
use crate::shapes::{
    MODULES, account_tool, business_address, client, contact_email, contact_name, contact_phone, contact_website, country_code, currency, defaults, feature_switch, id, instant,
    lockable_setting, money, page_input, plain_address, stored_address, with_whole_phone,
};
use crate::store::{
    BILLING_ROOM, BILLING_STATES, BOOKINGS_CHECK, BOOKINGS_FREED, ClientContact, ClientOrder, ClientRow, ClientState, DAY_MS, LiveSubscription, LoadOptions, MONEY_HELD,
    Attention, WALLET_READ, account_name, all_clients, attention_by_client, change_client, client_in, client_out, default_brand, find_clients, last_staff_sign_ins, live_subscriptions,
    load, load_client, refuse_own_business, log_client, past_restoring, raise_client_created, require_account_scope, require_brand, require_nothing_priced, require_owner, require_plan_room,
    require_room_for_sub_account, same, state_of, write_client,
};

const LOCK_OF: [(&str, &str); 6] = [("name", "name"), ("address", "address"), ("country", "address"), ("logoFileId", "logo"), ("timeZone", "timeZone"), ("brandId", "brand")];

const PURGE_BATCH: i64 = 5_000;
const PLAN_ASSIGN: &str = "client-plans.assign";
const INVITE: &str = "users.invite";
const SLICE_CLOSE: &str = "wallet.slices.close";
const ZONE_READ: &str = "settings.get";

pub const CLIENT_EXPORT_KIND: &str = "client-export";

fn ai_switches() -> Vec<String> {
    AI_FEATURES.iter().map(|f| ai_switch_key(f)).collect()
}

fn switch(module: &str, on: bool, set_by: &str, may_change: bool) -> Value {
    json!({ "module": module, "on": on, "setBy": set_by, "subAccountMayChange": may_change })
}

pub async fn features_of(db: &Db, features: &Map<String, Value>, client_plan_id: Option<&str>) -> Result<Vec<Value>, Error> {
    let plan = match client_plan_id {
        None => None,
        Some(plan_id) => one(db, "SELECT modules FROM client_plans WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(plan_id)]).await?,
    };
    let plan_modules: Option<Vec<String>> =
        plan.map(|p| p.value("modules").as_array().map(|a| a.iter().filter_map(|m| m.as_str().map(str::to_owned)).collect()).unwrap_or_default());
    let mut out = Vec::new();
    for module in MODULES {
        let own = features.get(module);
        let own_on = own.and_then(|o| o.get("on")).and_then(Value::as_bool).unwrap_or(false);
        let own_by = own.and_then(|o| o.get("setBy")).and_then(Value::as_str).unwrap_or_default();
        if own.is_some() && own_by == "account" {
            out.push(switch(module, own_on, own_by, false));
        } else if let Some(modules) = plan_modules.as_ref().filter(|m| !m.is_empty()) {
            out.push(switch(module, modules.iter().any(|m| m == module), "client-plan", false));
        } else if own.is_some() {
            out.push(switch(module, own_on, own_by, true));
        } else {
            out.push(switch(module, true, "default", true));
        }
    }
    for module in ai_switches() {
        match features.get(&module) {
            Some(own) => {
                let by = own.get("setBy").and_then(Value::as_str).unwrap_or_default();
                out.push(switch(&module, own.get("on").and_then(Value::as_bool).unwrap_or(false), by, by != "account"));
            }
            None => out.push(switch(&module, true, "default", true)),
        }
    }
    Ok(out)
}

pub async fn features_now(db: &Db, client: &ClientRow) -> Result<Vec<Value>, Error> {
    let running = one(db, "SELECT public.running_client_plan(tenancy.account_id(), $1)::text AS id", &[Param::from(client.id.as_str())]).await?.and_then(|r| r.str("id"));
    features_of(db, &client.features, running.as_deref()).await
}

pub fn plan_features(modules: &[String]) -> Vec<Value> {
    MODULES
        .iter()
        .map(|module| {
            switch(module, modules.is_empty() || modules.iter().any(|m| m == module), if modules.is_empty() { "default" } else { "client-plan" }, false)
        })
        .collect()
}

fn contact_field(input: &Value, key: &str, before: &Option<String>) -> Option<String> {
    match input.get(key) {
        None => before.clone(),
        Some(v) => v.as_str().map(str::to_owned),
    }
}

fn with_contact(before: &ClientContact, input: &Value) -> ClientContact {
    ClientContact {
        phone: contact_field(input, "phone", &before.phone),
        website: contact_field(input, "website", &before.website),
        email: contact_field(input, "email", &before.email),
        name: contact_field(input, "contactName", &before.name),
    }
}

fn limit_parts() -> Schema {
    z::object([("own", z::number().int().nullable()), ("plan", z::number().int().nullable()), ("inForce", z::number().int().nullable())])
}

fn limit_in() -> Schema {
    z::number().int().min(1).max(100_000_000).nullable().optional()
}

fn contact_out(c: &ClientContact) -> [(&'static str, Value); 4] {
    [("phone", json!(c.phone)), ("website", json!(c.website)), ("email", json!(c.email)), ("contactName", json!(c.name))]
}

fn address_of(stored: &Value) -> Value {
    stored_address().parse(stored).unwrap_or(Value::Null)
}

fn with_fields(mut base: Value, more: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    if let Value::Object(map) = &mut base {
        for (k, v) in more {
            map.insert(k.to_owned(), v);
        }
    }
    base
}

fn feature_keys(features: &Map<String, Value>) -> Vec<String> {
    madops_base::js::js_keys(features).into_iter().cloned().collect()
}

pub fn check_modules(features: &Map<String, Value>, path: &str, client_plan: bool) -> Result<(), ToolError> {
    let keys = feature_keys(features);
    if keys.is_empty() {
        return Err(invalid(path, "Choose at least one module to switch on or off."));
    }
    let ai = ai_switches();
    for key in keys {
        if MODULES.contains(&key.as_str()) {
            continue;
        }
        if ai.contains(&key) {
            if client_plan {
                return Err(invalid(&format!("{path}.{key}"), format!("AI features are switched for each Sub-account, not on a Client plan; switch {key} on the Sub-account.")));
            }
            continue;
        }
        let message = match key.strip_prefix("ai.") {
            Some(rest) => format!("There is no AI feature \"{rest}\"; they are {}.", AI_FEATURES.join(", ")),
            None => format!("There is no module \"{key}\"; they are {}.", MODULES.join(", ")),
        };
        return Err(invalid(&format!("{path}.{key}"), message));
    }
    Ok(())
}

pub fn plan_modules(path: &str, modules: &[String]) -> Result<Vec<String>, ToolError> {
    if modules.is_empty() {
        return Err(invalid(path, "Choose at least one feature."));
    }
    let on: Map<String, Value> = modules.iter().map(|m| (m.clone(), json!(true))).collect();
    check_modules(&on, path, true)?;
    Ok(if MODULES.iter().all(|m| on.contains_key(*m)) { Vec::new() } else { super::unique(modules) })
}

pub fn with_switches(state: ClientState, features: &Map<String, Value>, set_by: &str) -> ClientState {
    let mut next = state.features.clone();
    for key in feature_keys(features) {
        let on = features.get(&key).cloned().unwrap_or(Value::Null);
        next.insert(key, json!({ "on": on, "setBy": set_by }));
    }
    ClientState { features: next, ..state }
}

pub async fn losing_marketing(db: &Db, ids: &[String], features: Option<&Map<String, Value>>) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    for id in ids.iter().filter(|_| features.and_then(|f| f.get("marketing")) == Some(&json!(false))) {
        if features_now(db, &load(db, id).await?).await?.iter().any(|f| f["module"] == "marketing" && f["on"] == true) {
            out.push(id.clone());
        }
    }
    Ok(out)
}

pub async fn refuse_new_ads(ctx: &Ctx, whose: Whose<'_>, input: &Value) -> Result<(), Error> {
    if input["runningAds"] == "pause"
        && let Some(still) = running_ads::still(ctx, whose).await?
    {
        return Err(invalid("runningAds", format!("Nothing was changed, because ads started meanwhile. {still} Try again.")).into());
    }
    Ok(())
}

pub async fn settle_plan_ads(ctx: &Ctx, plan: &PlanRow, modules: &[String], input: &Value) -> Result<(), Error> {
    let marketing = |modules: &[String]| modules.is_empty() || modules.iter().any(|m| m == "marketing");
    if !marketing(modules) && (marketing(&plan.modules) || input["runningAds"] == "pause") {
        if input["runningAds"] != "keep" && !call_reach(db_of(ctx)?).await?.whole {
            let said = "Ads of clients you can't see may still run, and can't be paused from here. To make the change anyway, let them go on spending (runningAds keep in client-plans.update or clients.features.set).";
            return Err(forbidden(said, None).with_field("runningAds", said).into());
        }
        let whose = Whose::ClientPlan(&plan.id);
        running_ads::settle(ctx, whose, input, "changed").await?;
        if load_plan(db_of(ctx)?, &plan.id, true).await?.version != plan.version {
            return Err(invalid("runningAds", "The plan was edited meanwhile, so nothing changed here. Ads that were to be paused are paused. Look at the plan and try again.").into());
        }
        refuse_new_ads(ctx, whose, input).await?;
    }
    Ok(())
}

pub fn with_tags(state: ClientState, add: &[String], remove: &[String]) -> ClientState {
    let lower: Vec<String> = remove.iter().map(|t| t.to_lowercase()).collect();
    let mut tags: Vec<String> = state.tags.iter().filter(|t| !lower.contains(&t.to_lowercase())).cloned().collect();
    for tag in add {
        if !tags.iter().any(|t| t.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag.clone());
        }
    }
    ClientState { tags, ..state }
}

pub async fn clients_in_reach(db: &Db, ids: &[String]) -> Result<crate::store::IdMap<ClientRow>, Error> {
    let found = find_clients(db, ids).await?;
    for id in ids {
        match client_in(&found, id) {
            Some(c) if c.deleted_at.is_none() => {}
            _ => return Err(ToolError::new(ErrorCode::NotFound, format!("Sub-account {id} was not found.")).into()),
        }
    }
    Ok(found)
}

pub async fn client_export_logged_as(ctx: Ctx, snapshot: Value) -> Result<Value, Error> {
    let Some(ids) = snapshot.get("ids").and_then(Value::as_array) else { return Ok(snapshot) };
    let asked: Vec<String> = ids.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect();
    let reached: HashSet<String> = all_clients(db_of(&ctx)?, ClientOrder::Id, Some(&asked)).await?.into_iter().map(|c| c.id).collect();
    let only = ctx.visibility.sub_accounts.as_ref();
    let kept_ids: Vec<String> = asked.into_iter().filter(|id| reached.contains(id) && only.is_none_or(|o| o.contains(id))).collect();
    let mut out = snapshot.as_object().cloned().unwrap_or_default();
    out.insert("count".into(), json!(kept_ids.len()));
    out.insert("ids".into(), json!(kept_ids));
    Ok(Value::Object(out))
}

async fn account_zone(ctx: &Ctx) -> Result<String, Error> {
    let read = ctx.tools().call(ZONE_READ, json!({ "key": "general.time-zone" })).await?;
    let value = read.data().and_then(|d| d.get("value")).and_then(Value::as_str).map(str::to_owned);
    Ok(value.filter(|v| is_named_time_zone(v)).unwrap_or_else(|| "UTC".to_owned()))
}

pub async fn set_first_zone(ctx: &Ctx, id: &str, zone: Option<&str>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let zone = match zone {
        Some(zone) => zone.to_owned(),
        None => madops_base::record::account_zone(db, &ctx.tenant.account_id).await?,
    };
    db.execute("UPDATE client_settings SET time_zone = $2 WHERE account_id = tenancy.account_id() AND sub_account_id = $1", &[Param::from(id), Param::from(zone)]).await?;
    Ok(())
}

fn address_zone(input: &Value, usual: String) -> String {
    let address = &input["address"];
    match address["country"].as_str().or_else(|| text(input, "country")) {
        Some(country) => address_time_zone(country, address["region"].as_str().unwrap_or_default(), &usual),
        None => usual,
    }
}

fn permission(module: &'static str, action: RoleAction) -> Permission {
    Permission { module, action }
}

fn at_sub(id: &str, key: Option<&str>) -> NestedCallOptions {
    NestedCallOptions { sub_account_id: Some(id.to_owned()), key: key.map(str::to_owned), ..NestedCallOptions::default() }
}

fn rights_now() -> NestedCallOptions {
    NestedCallOptions { rights_now: true, ..NestedCallOptions::default() }
}

async fn open_business(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account_scope(&ctx, None)?;
    let db = db_of(&ctx)?;
    require_owner(db, &ctx.tenant, "open the agency’s own business").await?;
    let row = one(db, "SELECT business_id, made FROM account_open_operating_business()", &[]).await?;
    let Some(business_id) = row.as_ref().and_then(|r| r.str("business_id")).filter(|s| !s.is_empty()) else {
        return Err(invalid("account", "Only an empty agency on Free can open its operating workspace here.").into());
    };
    let answer = json!({ "subAccountId": business_id });
    if row.and_then(|r| r.bool("made")) != Some(true) {
        return Ok(kept(&ctx, answer));
    }
    set_first_zone(&ctx, &business_id, None).await?;
    raise_client_created(&ctx, &business_id);
    Ok(answer)
}

fn open_business_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.operating-business.open",
        title: "Open the agency’s own business",
        owner: true,
        description: "Use this to open the operating workspace for an empty agency on Free. Its Account Owner can safely reopen the same workspace. Existing client businesses keep their identity.",
        input: z::object([]),
        output: z::object([("subAccountId", id())]),
        tables: vec!["accounts", "sub_accounts", "client_settings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The agency’s own business stays with its Account."),
        permission: permission("clients", RoleAction::Create),
        examples: vec![json!({})],
        handler: handler(open_business),
        ..defaults()
    })
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account_scope(&ctx, Some("Sub-accounts are created by the Account"))?;
    let db = db_of(&ctx)?;
    let input = with_whole_phone(input, None)?;
    let time_zone = match text(&input, "timeZone") {
        Some(zone) => zone.to_owned(),
        None => address_zone(&input, account_zone(&ctx).await?),
    };
    require_room_for_sub_account(&ctx, "name").await?;
    let brand_id = match text(&input, "brandId") {
        Some(brand) => brand.to_owned(),
        None => default_brand(db).await?,
    };
    if let Some(brand) = text(&input, "brandId") {
        require_brand(&ctx, brand, "brandId").await?;
    }
    if let Some(plan_id) = text(&input, "clientPlanId") {
        let plan = one(db, "SELECT brand_id FROM client_plans WHERE account_id = tenancy.account_id() AND id = $1 AND deleted_at IS NULL", &[Param::from(plan_id)]).await?;
        if plan.is_none_or(|p| p.string("brand_id") != brand_id) {
            return Err(invalid("clientPlanId", "That Client plan is not one of the Brand's.").into());
        }
    }
    let sub_id = new_id();
    let now = ctx.now();
    let currency = match text(&input, "currency") {
        Some(c) => c.to_owned(),
        None => one(db, &format!("SELECT {ACCOUNT_CURRENCY} AS currency"), &[]).await?.and_then(|r| r.str("currency")).unwrap_or_else(|| "USD".to_owned()),
    };
    let name = text(&input, "name").unwrap_or_default().to_owned();
    let country = text(&input, "country").map(str::to_owned);
    db.query(
        "SELECT account_create_sub_account($1, $2, $3, $4, $5, $6)",
        &[Param::from(sub_id.as_str()), Param::from(brand_id.as_str()), Param::from(name.as_str()), Param::from(time_zone.as_str()), Param::from(country.clone()), Param::from(currency.as_str())],
    )
    .await?;
    let state = ClientState {
        name,
        brand_id: brand_id.clone(),
        time_zone,
        country,
        currency,
        address: input.get("address").cloned().unwrap_or(Value::Null),
        contact: with_contact(&ClientContact::default(), &input),
        limits: NO_LIMITS,
        logo_file_id: None,
        client_plan_id: text(&input, "clientPlanId").map(str::to_owned),
        tags: Vec::new(),
        locked: Vec::new(),
        features: Map::new(),
        paused_at: None,
        deleted_at: None,
    };
    if given(&input, "snapshotId") && given(&input, "starterId") {
        return Err(invalid("starterId", "Start from one Snapshot: an own Snapshot (snapshotId) or a starter (starterId), not both.").into());
    }
    let source = match (text(&input, "snapshotId"), text(&input, "starterId")) {
        (Some(snapshot), _) => Some(("snapshotId", json!({ "id": snapshot, "subAccountIds": [sub_id] }))),
        (None, Some(starter)) => Some(("starterId", json!({ "starterId": starter, "subAccountIds": [sub_id] }))),
        (None, None) => None,
    };
    if !state.address.is_null() || !same(&state.contact.to_json(), &ClientContact::default().to_json()) {
        db.query(
            "UPDATE client_settings SET address = $2, contact = $3 WHERE sub_account_id = $1 AND account_id = tenancy.account_id()",
            &[Param::from(sub_id.as_str()), if state.address.is_null() { Param::Null } else { Param::json(&state.address) }, Param::json(&state.contact.to_json())],
        )
        .await?;
    }
    if let Some((field, from)) = source {
        if let CallResult::Err(error) = ctx.tools().call_with("snapshots.apply", from, rights_now()).await? {
            if error.code == ErrorCode::ApprovalRequired {
                return Err(error.into());
            }
            return Err(invalid(field, format!("The Snapshot could not be applied: {}", error.message)).into());
        }
    }
    log_client(&ctx, &sub_id, None, (Some(&state), 1), false);
    raise_client_created(&ctx, &sub_id);
    let invites = input.get("inviteAdmin") == Some(&Value::Bool(true));
    if invites {
        let Some(email) = text(&input, "email") else { return Err(invalid("email", "Give the email address to invite.").into()) };
        let asked = json!({ "email": email, "role": { "builtIn": "admin" }, "expectedSeatPrice": null });
        if let CallResult::Err(error) = ctx.tools().call_with(INVITE, asked, NestedCallOptions { sub_account_id: Some(sub_id.clone()), ..rights_now() }).await? {
            return Err(error.into());
        }
    }
    let mut started = json!({ "paymentRequestUrl": null, "trialDays": 0, "setupFee": null });
    if let Some(plan_id) = text(&input, "clientPlanId") {
        match ctx.tools().call_with(PLAN_ASSIGN, json!({ "subAccountId": sub_id, "clientPlanId": plan_id }), rights_now()).await? {
            CallResult::Err(error) => {
                if error.code == ErrorCode::ApprovalRequired || error.code == ErrorCode::Forbidden {
                    return Err(error.into());
                }
                return Err(invalid("clientPlanId", format!("The Sub-account could not start on the Client plan, so it was not created: {}", error.message)).into());
            }
            CallResult::Ok { data, .. } => started = data,
        }
    }
    Ok(json!({
        "id": sub_id,
        "name": state.name,
        "brandId": brand_id,
        "timeZone": state.time_zone,
        "country": state.country,
        "currency": state.currency,
        "clientPlanId": state.client_plan_id,
        "tags": [],
        "pausedAt": null,
        "deletedAt": null,
        "createdAt": iso_ms(now),
        "paymentRequestUrl": started["paymentRequestUrl"],
        "trialDays": started["trialDays"],
        "setupFee": started["setupFee"],
        "invited": invites,
    }))
}

fn create_tool() -> Tool {
    account_tool(Tool {
        name: "clients.create",
        calls: Some(Calls::Only(vec!["snapshots.apply", PLAN_ASSIGN, INVITE])),
        title: "Create a Sub-account",
        description: "Creates a Sub-account for a client, in a Brand of the Account (absent: the default Brand), with its time zone (absent: the one its address or country is in, else the Account's default, Settings' general.time-zone at Account scope, else UTC), country and currency (absent: the Account's own business's, else the one its sign-up chose, else US dollars; clients.update changes it only while nothing is priced or paid in it), and optionally its address and contact details (phone, website, email, the name to ask for; nobody is emailed unless inviteAdmin asks for it). With inviteAdmin, the person at email is invited as the Sub-account's Admin, as users.invite does; when they cannot be, nothing is created. Given a Client plan (clientPlanId) it starts on it as client-plans.assign does and answers the payment request's page (paymentRequestUrl), its free trial (trialDays) and its setup fee (setupFee); when the plan cannot be started, nothing is created. It can start from one of the Account's Snapshots (snapshotId) or a starter Snapshot for its kind of business (starterId, from snapshots.starters.list). The Account's Plan limits how many Sub-accounts it may have.",
        input: z::object([
            ("name", z::string().trim().min(1)),
            ("brandId", id().optional()),
            ("timeZone", time_zone().optional()),
            ("country", country_code().optional()),
            ("currency", currency().optional()),
            ("address", business_address().optional()),
            ("phone", contact_phone().optional()),
            ("website", contact_website().optional()),
            ("email", contact_email().optional()),
            ("contactName", contact_name().optional()),
            ("inviteAdmin", z::boolean().optional()),
            ("clientPlanId", id().optional()),
            ("snapshotId", id().optional()),
            ("starterId", z::string().trim().min(1).optional()),
        ]),
        output: client().extend([
            ("paymentRequestUrl", madops_base::bearer::bearer_text(z::url()).nullable()),
            ("trialDays", z::number().int()),
            ("setupFee", money().nullable()),
            ("invited", z::boolean()),
        ]),
        not_shown_once: vec!["paymentRequestUrl"],
        tables: vec!["sub_accounts", "client_settings", "user_reach"],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::Create),
        includes: vec![BILLING_ROOM, ZONE_READ],
        examples: vec![json!({ "name": "Dunmore", "timeZone": "Europe/Paris", "currency": "EUR" })],
        handler: handler(create),
        ..defaults()
    })
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = text(&input, "id").unwrap_or_default().to_owned();
    let in_session = ctx.tenant.sub_account_id.is_some();
    if in_session && ctx.tenant.sub_account_id.as_deref() != Some(id.as_str()) {
        return Err(not_found().into());
    }
    if let Some(brand) = text(&input, "brandId") {
        if in_session {
            return Err(ToolError::new(ErrorCode::Forbidden, format!("{} manages which Brand this Sub-account is in.", account_name(db).await?)).into());
        }
        require_brand(&ctx, brand, "brandId").await?;
    }
    if let Some(currency) = text(&input, "currency") {
        let shown = load(db, &id).await?;
        if currency != shown.currency {
            require_nothing_priced(&ctx, &id, &shown.currency, "currency").await?;
        }
    }
    let before = load_client(db, &id, LoadOptions { lock: true, trash: false }).await?;
    let input = with_whole_phone(input, before.address.get("country").and_then(Value::as_str).or(before.country.as_deref()))?;
    if in_session {
        let locked: Vec<&str> =
            LOCK_OF.iter().filter(|(field, setting)| given(&input, field) && before.locked.iter().any(|l| l == setting)).map(|(field, _)| *field).collect();
        if !locked.is_empty() {
            return Err(ToolError::new(ErrorCode::Forbidden, format!("{} manages this Sub-account's {}; ask them to change it.", account_name(db).await?, locked.join(", "))).into());
        }
    }
    let zone_copy = match text(&input, "timeZone") {
        Some(zone) if in_session && zone != before.time_zone => Some(linked_copy(&ctx, &setting_id(&id, "general.time-zone")).await?),
        _ => None,
    };
    if zone_copy.as_ref().is_some_and(|c| !c.may_edit) {
        return Err(forbidden("The Account set this time zone as a locked Shared item, so it cannot be changed here.", None).into());
    }
    if let Some(logo) = text(&input, "logoFileId") {
        if before.logo_file_id.as_deref() != Some(logo) {
            if let CallResult::Err(error) = ctx.tools().call_with("media.files.public-link", json!({ "id": logo }), at_sub(&id, None)).await? {
                if error.code == ErrorCode::NotFound {
                    return Err(invalid("logoFileId", "Choose an image from this Sub-account's media library.").into());
                }
                return Err(error.into());
            }
        }
    }
    let after = change_client(
        &ctx,
        db,
        &id,
        |c| {
            let mut s = state_of(c);
            if let Some(name) = text(&input, "name") {
                s.name = name.to_owned();
            }
            if let Some(brand) = text(&input, "brandId") {
                s.brand_id = brand.to_owned();
            }
            if let Some(zone) = text(&input, "timeZone") {
                s.time_zone = zone.to_owned();
            }
            if let Some(country) = text(&input, "country") {
                s.country = Some(country.to_owned());
            }
            if let Some(currency) = text(&input, "currency") {
                s.currency = currency.to_owned();
            }
            if let Some(address) = input.get("address") {
                if !same(&plain_address(address), &plain_address(&address_of(&c.address))) {
                    s.address = address.clone();
                }
            }
            if let Some(logo) = input.get("logoFileId") {
                s.logo_file_id = logo.as_str().map(str::to_owned);
            }
            s.contact = with_contact(&c.contact, &input);
            Ok(s)
        },
        false,
    )
    .await?;
    if let Some(copy) = &zone_copy {
        override_copy_edited(&ctx, copy).await?;
    }
    Ok(client_out(&after))
}

fn update_tool() -> Tool {
    let mut includes = vec![COPY_OVERRIDE];
    includes.extend(MONEY_HELD);
    includes.push(WALLET_READ);
    account_tool(Tool {
        name: "clients.update",
        title: "Change a Sub-account's details",
        description: "Changes a Sub-account's name, Brand, time zone, country, currency, address, logo or contact details (phone, website, email, contactName; null clears one). Its currency changes only while nothing in it holds an amount (no price, invoice, estimate, order, payment, subscription, payment link, amount-off coupon, gift card, shipping rate or invoice schedule, no late fee or tips of an amount, no Calendar price, deposit or rate, no priced Offer, no Opportunity with a value, trashed ones included) and it has no Sub-account Wallet of its own (a rebilled one has); after that it stays. From the Sub-account's own Settings its Admins change what the Account has not locked; a locked setting is refused, saying the Account manages it.",
        input: z::object([
            ("id", id()),
            ("name", z::string().trim().min(1).optional()),
            ("brandId", id().optional()),
            ("timeZone", time_zone().optional()),
            ("country", country_code().optional()),
            ("currency", currency().optional()),
            ("address", business_address().optional()),
            ("logoFileId", id().nullable().optional()),
            ("phone", contact_phone().nullable().optional()),
            ("website", contact_website().nullable().optional()),
            ("email", contact_email().nullable().optional()),
            ("contactName", contact_name().nullable().optional()),
        ]),
        output: client(),
        scope: ToolScope::Either,
        principals: madops_base::record::PRINCIPALS.to_vec(),
        tables: vec!["sub_accounts", "client_settings"],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::Edit),
        includes,
        calls: Some(Calls::Only(vec!["media.files.public-link"])),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Acme Dental" }), json!({ "id": EXAMPLE_ID, "timeZone": "Europe/Paris" })],
        handler: handler(update),
        ..defaults()
    })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = text(&input, "id").unwrap_or_default().to_owned();
    if ctx.tenant.sub_account_id.as_ref().is_some_and(|s| *s != id) {
        return Err(not_found().into());
    }
    if ctx.visibility.sub_accounts.as_ref().is_some_and(|o| !o.contains(&id)) {
        return Err(not_found().into());
    }
    let db = db_of(&ctx)?;
    let trash = ctx.tenant.sub_account_id.is_none() && input.get("includeTrash") == Some(&Value::Bool(true));
    let client = load_client(db, &id, LoadOptions { lock: false, trash }).await?;
    if client.deleted_at.is_some() {
        let mut out = with_fields(client_out(&client), [("address", Value::Null)]);
        out = with_fields(out, contact_out(&ClientContact::default()));
        return Ok(with_fields(out, [("logoFileId", Value::Null), ("locked", json!([])), ("limits", limits_in_force(&NO_LIMITS, &NO_LIMITS).to_json())]));
    }
    let mut out = client_out(&client);
    if client.operating_business {
        out = with_fields(out, [("operatingBusiness", Value::Bool(true))]);
    }
    out = with_fields(out, [("address", address_of(&client.address))]);
    out = with_fields(out, contact_out(&client.contact));
    let limits = client_limits(db, &client.id, &client.limits).await?;
    Ok(with_fields(out, [("logoFileId", json!(client.logo_file_id)), ("locked", json!(client.locked)), ("limits", limits.to_json())]))
}

fn get_tool() -> Tool {
    account_tool(Tool {
        name: "clients.get",
        title: "Read a Sub-account's details",
        description: "A Sub-account's name, Brand, time zone, country, currency, address, contact details (phone, website, email, contactName), logo (its file id), Client plan and tags, which of its settings the Account locked, and its User and Contact limits (limits: its own, its Client plan's and the one in force, null meaning none). From the Sub-account's own session, only its own: its Settings read its time zone here, the one every module's dates follow, and its business profile. In Account scope, includeTrash also returns a trashed Sub-account's directory information. Its address, contact, logo, locks and limits stay empty.",
        input: z::object([("id", id()), ("includeTrash", z::query_boolean().optional())]),
        output: client().extend([
            ("operatingBusiness", z::literal(true).optional()),
            ("address", stored_address().nullable()),
            ("phone", z::string().nullable()),
            ("website", z::string().nullable()),
            ("email", z::string().nullable()),
            ("contactName", z::string().nullable()),
            ("logoFileId", id().nullable()),
            ("locked", z::array(lockable_setting())),
            ("limits", z::object([("users", limit_parts()), ("contacts", limit_parts())])),
        ]),
        scope: ToolScope::Either,
        principals: madops_base::record::PRINCIPALS.to_vec(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..defaults()
    })
}

fn billing() -> Schema {
    z::object([
        ("state", z::enumeration(&["paused", "past-due", "awaiting-payment", "cancelling", "trialing", "active", "none"])),
        ("clientPlanId", id().nullable()),
        ("planName", z::string().nullable()),
        ("nextChargeAt", instant().nullable()),
        ("nextCharge", money().nullable()),
    ])
}

const SORTS: [&str; 6] = ["name", "createdAt", "lastStaffSignInAt", "billingState", "nextChargeAt", NEEDS_ATTENTION];
const NEEDS_ATTENTION: &str = "needsAttention";

fn list_filters() -> Vec<(&'static str, Schema)> {
    vec![
        ("q", z::string().optional()),
        ("brandId", id().optional()),
        ("clientPlanId", id().optional()),
        ("tag", z::string().optional()),
        ("paused", z::query_boolean().optional()),
        ("trash", z::query_boolean().optional()),
        ("billingState", list_param(z::enumeration(&BILLING_STATES)).optional()),
        ("signedInSince", instant().optional()),
        ("notSignedInSince", instant().optional().describe("Keeps those whose staff have not signed in since then, ones never signed in included.")),
        ("sort", z::enumeration(&SORTS).optional()),
        ("direction", z::enumeration(&["asc", "desc"]).optional()),
    ]
}

struct Matching {
    c: ClientRow,
    signed_in: Option<String>,
    billing: Option<Value>,
    attention: Attention,
}

async fn with_attention(ctx: &Ctx, mut matching: Vec<Matching>) -> Result<Vec<Matching>, Error> {
    if !matching.is_empty() {
        let mut found = attention_by_client(ctx, &matching.iter().map(|m| &m.c).collect::<Vec<_>>()).await?;
        for m in &mut matching {
            m.attention = found.remove(&m.c.id).unwrap_or_default();
        }
    }
    Ok(matching)
}

fn billing_of(c: &ClientRow, subscriptions: Option<&BTreeMap<String, LiveSubscription>>) -> Option<Value> {
    let subscriptions = subscriptions?;
    let sub = subscriptions.get(&c.id);
    let state = match sub {
        None => "none".to_owned(),
        Some(_) if c.paused_at.is_some() => "paused".to_owned(),
        Some(s) => s.status.clone(),
    };
    Some(json!({
        "state": state,
        "clientPlanId": sub.map(|s| s.client_plan_id.clone()),
        "planName": sub.map(|s| s.plan_name.clone()),
        "nextChargeAt": sub.and_then(|s| s.next_charge_at.clone()),
        "nextCharge": sub.and_then(|s| s.next_charge.clone()),
    }))
}

fn ms(text: &str) -> Option<i64> {
    date_parse(text)
}

async fn matching_clients(input: &Value, ctx: &Ctx) -> Result<Vec<Matching>, Error> {
    let db = db_of(ctx)?;
    if let Some(plan_id) = text(input, "clientPlanId") {
        if one(db, "SELECT 1 FROM client_plans WHERE account_id = tenancy.account_id() AND id = $1 AND deleted_at IS NULL", &[Param::from(plan_id)]).await?.is_none() {
            return Err(invalid("clientPlanId", format!("There is no Client plan {plan_id}.")).into());
        }
    }
    let sees_billing = ctx.services.may_do("client-plans", RoleAction::View).await?;
    let sort = text(input, "sort");
    if !sees_billing && (given(input, "billingState") || sort == Some("billingState") || sort == Some("nextChargeAt")) {
        return Err(forbidden(format!("Your Role does not allow you to {}, which billing needs.", right_in_words("client-plans", "view")), None).into());
    }
    let only = ctx.visibility.sub_accounts.clone();
    let all: Vec<ClientRow> = all_clients(db, ClientOrder::Name, None).await?.into_iter().filter(|c| only.as_ref().is_none_or(|o| o.contains(&c.id))).collect();
    let sign_ins = last_staff_sign_ins(db).await?;
    let subscriptions = if sees_billing { Some(live_subscriptions(db).await?) } else { None };
    let q = text(input, "q").map(|q| madops_base::shared::js::trim(q).to_lowercase());
    let tag = text(input, "tag").map(|t| madops_base::shared::js::trim(t).to_lowercase());
    let states = input.get("billingState").map(|_| texts(input, "billingState"));
    let since = text(input, "signedInSince").and_then(ms);
    let not_since = text(input, "notSignedInSince").and_then(ms);
    let trash = input.get("trash") == Some(&Value::Bool(true));
    let paused = input.get("paused").and_then(Value::as_bool);
    let brand = text(input, "brandId");
    let plan = text(input, "clientPlanId");
    let mut matching: Vec<Matching> = all
        .into_iter()
        .map(|c| {
            let signed_in = sign_ins.get(&c.id).cloned();
            let billing = billing_of(&c, subscriptions.as_ref());
            Matching { c, signed_in, billing, attention: Attention::default() }
        })
        .filter(|m| {
            let c = &m.c;
            (if trash { c.deleted_at.is_some() } else { c.deleted_at.is_none() })
                && q.as_ref().is_none_or(|q| q.is_empty() || c.name.to_lowercase().contains(q.as_str()))
                && brand.is_none_or(|b| c.brand_id == b)
                && plan.is_none_or(|p| c.client_plan_id.as_deref() == Some(p))
                && tag.as_ref().is_none_or(|t| c.tags.iter().any(|x| x.to_lowercase() == *t))
                && paused.is_none_or(|p| c.paused_at.is_some() == p)
                && states.as_ref().is_none_or(|s| m.billing.as_ref().is_some_and(|b| s.iter().any(|x| Some(x.as_str()) == b.get("state").and_then(Value::as_str))))
                && since.is_none_or(|since| m.signed_in.as_deref().and_then(ms).is_some_and(|at| at >= since))
                && not_since.is_none_or(|not_since| m.signed_in.as_deref().is_none_or(|s| ms(s).is_some_and(|at| at < not_since)))
        })
        .collect();
    let desc = text(input, "direction") == Some("desc");
    if sort == Some(NEEDS_ATTENTION) {
        matching = with_attention(ctx, matching).await?;
    }
    match sort {
        Some(sort) if sort != "name" => {
            let key = |row: &Matching| -> Option<i64> {
                match sort {
                    "createdAt" => ms(&row.c.created_at),
                    "lastStaffSignInAt" => row.signed_in.as_deref().and_then(ms),
                    "billingState" => row.billing.as_ref().map(|b| {
                        let state = b.get("state").and_then(Value::as_str).unwrap_or_default();
                        BILLING_STATES.iter().position(|s| *s == state).map_or(-1, |i| i as i64)
                    }),
                    NEEDS_ATTENTION => Some(row.attention.count * 2 + i64::from(row.attention.reason.is_some())),
                    _ => row.billing.as_ref().and_then(|b| b.get("nextChargeAt")).and_then(Value::as_str).filter(|s| !s.is_empty()).and_then(ms),
                }
            };
            let sign = if desc { -1 } else { 1 };
            matching.sort_by(|a, b| {
                let (x, y) = (key(a), key(b));
                match (x, y) {
                    _ if x == y => std::cmp::Ordering::Equal,
                    (None, _) => std::cmp::Ordering::Greater,
                    (_, None) => std::cmp::Ordering::Less,
                    (Some(x), Some(y)) => ((x - y) * sign).cmp(&0),
                }
            });
        }
        _ => {
            if desc {
                matching.reverse();
            }
        }
    }
    Ok(matching)
}

async fn trash_names(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let only = match &ctx.visibility.sub_accounts {
        None => Param::Null,
        Some(ids) => Param::array(ids),
    };
    let found = rows(
        db_of(&ctx)?,
        "SELECT s.id, s.name FROM client_settings c JOIN sub_accounts s ON (s.account_id, s.id) = (c.account_id, c.sub_account_id)
          WHERE c.account_id = (SELECT tenancy.account_id()) AND c.deleted_at IS NOT NULL
            AND ($1::uuid[] IS NULL OR s.id = ANY($1::uuid[])) ORDER BY lower(s.name), s.id",
        &[only],
    )
    .await?;
    Ok(json!({ "clients": found.iter().map(|r| json!({ "id": r.string("id"), "name": r.string("name") })).collect::<Vec<_>>() }))
}

fn trash_names_tool() -> Tool {
    account_tool(Tool {
        name: "clients.trash.names",
        title: "List names of Sub-accounts in the trash",
        description: "Use this to identify historical Sub-accounts in the trash by their current name and id, for example in Wallet usage. It lists only those you can reach.",
        input: z::object([]),
        output: z::object([("clients", z::array(z::object([("id", id()), ("name", z::string())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::View),
        examples: vec![json!({})],
        handler: handler(trash_names),
        ..defaults()
    })
}

async fn zone_of_address(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (country, region) = (text(&input, "country").unwrap_or_default(), text(&input, "region").unwrap_or_default());
    Ok(json!({ "timeZone": address_time_zone(country, region, &account_zone(&ctx).await?) }))
}

fn time_zone_tool() -> Tool {
    account_tool(Tool {
        name: "clients.time-zone.get",
        title: "Which time zone an address is in",
        description: "The time zone clients.create gives a Sub-account at this address when none is named: the country's, or the one of its state or region where a country has several.",
        input: z::object([("country", country_code()), ("region", z::string().max(200).optional().describe("Its state or region, as written."))]),
        output: z::object([("timeZone", z::string())]),
        tables: vec![],
        includes: vec![ZONE_READ],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::Create),
        examples: vec![json!({ "country": "US", "region": "Ohio" })],
        handler: handler(zone_of_address),
        ..defaults()
    })
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let matching = matching_clients(&input, &ctx).await?;
    let offset = text(&input, "cursor").map_or(Some(0), parse_int).unwrap_or(0).max(0) as usize;
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50) as usize;
    let count = matching.len();
    let mut page: Vec<Matching> = matching.into_iter().skip(offset).take(limit).collect();
    if text(&input, "sort") != Some(NEEDS_ATTENTION) {
        page = with_attention(&ctx, page).await?;
    }
    let clients: Vec<Value> = page
        .iter()
        .map(|m| {
            let mut out = client_out(&m.c);
            if m.c.operating_business {
                out = with_fields(out, [("operatingBusiness", Value::Bool(true))]);
            }
            with_fields(
                out,
                [
                    ("needsAttention", json!(m.attention.count)),
                    ("attentionReason", json!(m.attention.reason)),
                    ("lastStaffSignInAt", json!(m.signed_in)),
                    ("billing", m.billing.clone().unwrap_or(Value::Null)),
                    ("phone", json!(m.c.contact.phone)),
                    ("email", json!(m.c.contact.email)),
                ],
            )
        })
        .collect();
    Ok(json!({
        "clients": clients,
        "cursor": if offset + limit < count { Value::String((offset + limit).to_string()) } else { Value::Null },
        "count": count,
    }))
}

fn list_tool() -> Tool {
    account_tool(Tool {
        name: "clients.list",
        title: "List Sub-accounts",
        mcp_core: true,
        lists_places: true,
        description: "Use this to list the Sub-accounts you can reach, searchable by name (q) and filtered by Brand, Client plan, tag or paused, with each one's id, contact phone and email, Needs attention count and why it needs a look (attentionReason). Their ids or names are what sub_account takes.",
        input: madops_base::kit::list_query::with_query(page_input().extend(list_filters()), "q"),
        output: z::object([
            (
                "clients",
                z::array(client().extend([
                    ("operatingBusiness", z::literal(true).optional()),
                    ("needsAttention", z::number().int()),
                    ("attentionReason", z::string().nullable()),
                    ("lastStaffSignInAt", instant().nullable()),
                    ("billing", billing().nullable()),
                    ("phone", z::string().nullable()),
                    ("email", z::string().nullable()),
                ])),
            ),
            ("cursor", z::string().nullable()),
            ("count", z::number().int()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::View),
        examples: vec![
            json!({}),
            json!({ "q": "Acme" }),
            json!({ "trash": true }),
            json!({ "billingState": ["past-due", "paused"], "sort": "lastStaffSignInAt", "direction": "asc" }),
        ],
        handler: madops_base::kit::list_query::query_as("q", handler(list)),
        ..defaults()
    })
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let matching = matching_clients(&input, &ctx).await?;
    let status = |c: &ClientRow| if c.deleted_at.is_some() { "trash" } else if c.paused_at.is_some() { "paused" } else { "active" };
    let mut table: Vec<Vec<Value>> = vec![
        ["Name", "Status", "Billing state", "Client plan", "Tags", "Contact name", "Email", "Phone", "Website", "Created", "Last staff sign-in"].iter().map(|h| json!(h)).collect(),
    ];
    for m in &matching {
        let c = &m.c;
        let billing = |key: &str| m.billing.as_ref().and_then(|b| b.get(key)).and_then(Value::as_str).unwrap_or_default().to_owned();
        table.push(vec![
            json!(c.name),
            json!(status(c)),
            json!(billing("state")),
            json!(billing("planName")),
            json!(c.tags),
            json!(c.contact.name.clone().unwrap_or_default()),
            json!(c.contact.email.clone().unwrap_or_default()),
            json!(c.contact.phone.clone().unwrap_or_default()),
            json!(c.contact.website.clone().unwrap_or_default()),
            json!(c.created_at),
            json!(m.signed_in.clone().unwrap_or_default()),
        ]);
    }
    let csv = to_csv(&table);
    let ids: Vec<&str> = matching.iter().map(|m| m.c.id.as_str()).collect();
    ctx.activity.change(ChangeLine::new(CLIENT_EXPORT_KIND, new_id(), None, Some(json_object(&json!({ "count": matching.len(), "ids": ids }))), None, 1));
    Ok(json!({ "fileName": format!("sub-accounts-{}.csv", &iso_ms(ctx.now())[..10]), "csv": csv, "count": matching.len() }))
}

fn export_tool() -> Tool {
    account_tool(Tool {
        name: "clients.export",
        title: "Export Sub-accounts",
        description: "Exports the Sub-accounts you can reach as a CSV, with clients.list's filters and sort (every match, not one page): name, status, billing state, Client plan, tags, contact name, email, phone, website, created and last staff sign-in. Billing state and Client plan stay empty to a caller who may not view Client plans. It is a bulk export, so an internal agent waits for a person's approval.",
        input: z::object(list_filters()),
        output: z::object([("fileName", z::string()), ("csv", z::string()), ("count", z::number().int())]),
        tables: vec!["client_settings"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An export is a disclosure; it cannot be taken back."),
        sensitive: Some(Sensitivity::always(SensitiveKind::BulkExport)),
        permission: permission("clients", RoleAction::Export),
        examples: vec![json!({}), json!({ "paused": false, "tag": "dental" }), json!({ "trash": true })],
        handler: handler(export),
        ..defaults()
    })
}

async fn lock(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = text(&input, "id").unwrap_or_default().to_owned();
    let settings = texts(&input, "settings");
    let locking = input.get("locked") == Some(&Value::Bool(true));
    let after = change_client(
        &ctx,
        db_of(&ctx)?,
        &id,
        |c| {
            let mut set: Vec<String> = Vec::new();
            for s in &c.locked {
                if !set.contains(s) {
                    set.push(s.clone());
                }
            }
            for s in &settings {
                if locking {
                    if !set.contains(s) {
                        set.push(s.clone());
                    }
                } else {
                    set.retain(|x| x != s);
                }
            }
            set.sort_by(|a, b| madops_base::json::js_cmp(a, b));
            Ok(ClientState { locked: set, ..state_of(c) })
        },
        false,
    )
    .await?;
    Ok(json!({ "id": id, "locked": after.locked }))
}

fn lock_tool() -> Tool {
    account_tool(Tool {
        name: "clients.settings.lock",
        title: "Lock a Sub-account's settings",
        description: "Locks (or unlocks) settings of a Sub-account so its own Admins cannot change them: name, address, logo, time zone and Brand. Account staff still can.",
        input: z::object([("id", id()), ("settings", z::array(lockable_setting()).min(1)), ("locked", z::boolean())]),
        output: z::object([("id", id()), ("locked", z::array(lockable_setting()))]),
        tables: vec!["client_settings"],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::ManageSettings),
        examples: vec![json!({ "id": EXAMPLE_ID, "settings": ["name"], "locked": true })],
        handler: handler(lock),
        ..defaults()
    })
}

async fn tag(input: Value, ctx: Ctx, adding: bool) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let ids = texts(&input, "ids");
    let tags = texts(&input, "tags");
    clients_in_reach(db, &ids).await?;
    let mut out = Vec::new();
    for id in unique(&ids) {
        let before = load_client(db, &id, LoadOptions { lock: true, trash: false }).await?;
        let now = state_of(&before);
        let next = if adding { with_tags(now.clone(), &tags, &[]) } else { with_tags(now.clone(), &[], &tags) };
        if same(&now.to_json(), &next.to_json()) {
            out.push(client_out(&before));
            continue;
        }
        let version = write_client(db, &id, &next).await?;
        log_client(&ctx, &id, Some((&now, before.version)), (Some(&next), version), true);
        out.push(client_out(&ClientRow { version, state: next, ..before }));
    }
    if !ctx.activity.recorded() {
        return Ok(kept(&ctx, json!({ "clients": out })));
    }
    Ok(json!({ "clients": out }))
}

async fn tags_add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    tag(input, ctx, true).await
}

async fn tags_remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    tag(input, ctx, false).await
}

fn tag_tool(adding: bool) -> Tool {
    account_tool(Tool {
        name: if adding { "clients.tags.add" } else { "clients.tags.remove" },
        title: if adding { "Tag Sub-accounts" } else { "Untag Sub-accounts" },
        description: if adding { "Adds tags to Sub-accounts, to find and filter them in the client list." } else { "Use this to take tags off Sub-accounts (ids from clients.list): each loses the tags named and keeps its others; one without them is answered as it is." },
        input: z::object([("ids", z::array(id()).min(1)), ("tags", z::array(z::string().trim().min(1)).min(1))]),
        output: z::object([("clients", z::array(client()))]),
        tables: vec!["client_settings"],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::Edit),
        examples: vec![json!({ "ids": [EXAMPLE_ID], "tags": ["dental"] })],
        handler: if adding { handler(tags_add) } else { handler(tags_remove) },
        ..defaults()
    })
}

async fn features(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let wanted = input.get("features").and_then(Value::as_object).cloned().unwrap_or_default();
    let target = input.get("target").cloned().unwrap_or(Value::Null);
    let plan_id = text(&target, "clientPlanId").map(str::to_owned);
    check_modules(&wanted, "features", plan_id.is_some())?;
    if let Some(plan_id) = plan_id {
        require_account_scope(&ctx, Some("A Client plan's modules are managed by the Account"))?;
        let plan = load_plan(db, &plan_id, true).await?;
        let start: Vec<String> = if plan.modules.is_empty() { MODULES.iter().map(|m| (*m).to_owned()).collect() } else { plan.modules.clone() };
        let modules: Vec<String> = MODULES
            .iter()
            .filter(|m| match wanted.get(**m) {
                None => start.iter().any(|s| s == *m),
                Some(on) => on.as_bool() == Some(true),
            })
            .map(|m| (*m).to_owned())
            .collect();
        let sorted = |v: &[String]| {
            let mut v = v.to_vec();
            v.sort_by(|a, b| madops_base::json::js_cmp(a, b));
            json!(v)
        };
        settle_plan_ads(&ctx, &plan, &modules, &input).await?;
        if same(&sorted(&start), &sorted(&modules)) {
            return Ok(kept(&ctx, json!({ "features": plan_features(&plan.modules) })));
        }
        let modules = plan_modules("features", &modules)?;
        let before = plan_state(&plan);
        let next = crate::plan_store::PlanState { modules: modules.clone(), ..before.clone() };
        let version = write_plan(db, &plan.id, &next).await?;
        log_plan(&ctx, &plan.id, Some((&before, plan.version)), (&next, version));
        return Ok(json!({ "features": plan_features(&modules) }));
    }
    let id = text(&target, "subAccountId").unwrap_or_default().to_owned();
    let in_session = ctx.tenant.sub_account_id.is_some();
    if in_session && ctx.tenant.sub_account_id.as_deref() != Some(id.as_str()) {
        return Err(not_found().into());
    }
    let before = load_client(db, &id, LoadOptions { lock: true, trash: false }).await?;
    if in_session {
        let current = features_now(db, &before).await?;
        let managed: Vec<String> = feature_keys(&wanted)
            .into_iter()
            .filter(|m| current.iter().find(|f| f.get("module").and_then(Value::as_str) == Some(m.as_str())).and_then(|f| f.get("subAccountMayChange")) == Some(&Value::Bool(false)))
            .collect();
        if !managed.is_empty() {
            return Err(ToolError::new(ErrorCode::Forbidden, format!("{} manages {} for this Sub-account; ask them to change it.", account_name(db).await?, managed.join(", "))).into());
        }
    }
    let set_by = if in_session { "sub-account" } else { "account" };
    if !in_session {
        let losing = losing_marketing(db, std::slice::from_ref(&id), Some(&wanted)).await?;
        running_ads::settle(&ctx, Whose::SubAccounts(&losing), &input, "changed").await?;
    } else if given(&input, "runningAds") {
        return Err(invalid("runningAds", "Only the Account says what becomes of the ads that still run.").into());
    }
    let after = change_client(&ctx, db, &id, |c| Ok(with_switches(state_of(c), &wanted, set_by)), false).await?;
    let mut switches = Vec::new();
    for feature in AI_FEATURES {
        let key = ai_switch_key(feature);
        let was = before.features.get(&key);
        let Some(now) = after.features.get(&key) else { continue };
        let was_on = was.and_then(|w| w.get("on"));
        if was_on != now.get("on") || was.and_then(|w| w.get("setBy")) != now.get("setBy") {
            switches.push(json!({ "feature": feature, "on": now.get("on"), "setBy": now.get("setBy") }));
        }
    }
    if !switches.is_empty() {
        let mut event = BusinessEventInput::new(AI_FEATURES_SWITCHED, json_object(&json!({ "subAccountId": id, "switches": switches })));
        event.sub_account = LinePlace::of(Some(id.clone()));
        ctx.activity.event(event);
    }
    Ok(json!({ "features": features_now(db, &after).await? }))
}

fn features_tool() -> Tool {
    account_tool(Tool {
        name: "clients.features.set",
        title: "Switch modules for a Sub-account",
        description: "Switches modules on or off for a Sub-account or a Client plan, by the key the menu names them (contacts, conversations, opportunities, calendars, projects, payments and so on), and a Sub-account's AI features by `ai.<feature>` (ai.drafting, ai.routines and so on). A switch on a Sub-account wins over its Client plan's. From a Sub-account session its own Admins change only what the Account left to them. From the Account, while Ad campaigns made here still run in a Sub-account, or in those on the Client plan, runningAds says whether they are paused before its Marketing goes off; without it that is refused and names them, and switching it on again resumes none. The output lists every module's switch for the target.",
        input: z::object([
            ("target", z::union(vec![z::object([("subAccountId", id())]), z::object([("clientPlanId", id())])])),
            ("features", z::record(z::string(), z::boolean())),
            ("runningAds", running_ads::choice()),
        ]),
        output: z::object([("features", z::array(feature_switch()))]),
        scope: ToolScope::Either,
        principals: madops_base::record::PRINCIPALS.to_vec(),
        tables: vec!["client_settings", "client_plans"],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::Edit),
        includes: vec![running_ads::RUNNING, running_ads::PAUSE[0], running_ads::PAUSE[1], running_ads::PAUSE[2]],
        nested_authority: Some(true),
        examples: vec![json!({ "target": { "subAccountId": EXAMPLE_ID }, "features": { "opportunities": false } })],
        handler: handler(features),
        ..defaults()
    })
}

fn limit_input(input: &Value, key: &str, before: Option<i64>) -> Option<i64> {
    match input.get(key) {
        None => before,
        Some(v) => v.as_i64(),
    }
}

async fn limits_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account_scope(&ctx, Some("A Sub-account's limits are set by the Account"))?;
    if !given(&input, "users") && !given(&input, "contacts") {
        return Err(invalid("users", "Give a User limit (users), a Contact limit (contacts) or both; null removes one.").into());
    }
    let db = db_of(&ctx)?;
    let id = text(&input, "id").unwrap_or_default().to_owned();
    let after = change_client(
        &ctx,
        db,
        &id,
        |c| Ok(ClientState { limits: OwnLimits { users: limit_input(&input, "users", c.limits.users), contacts: limit_input(&input, "contacts", c.limits.contacts) }, ..state_of(c) }),
        false,
    )
    .await?;
    let limits = limits_in_force(&after.limits, &plan_limits(applied_plan(db, &after.id).await?.as_ref()));
    let seats = seat_use(db, &after.id).await?;
    let contacts = contacts_of(db, &after.id).await?;
    let held_users = seats.users + seats.waiting;
    let mut over = Vec::new();
    let mut words = Vec::new();
    if limits.users.in_force.is_some_and(|limit| held_users > limit) {
        over.push("users");
        words.push(format!("{} has {} Users and waiting invitations, more than its limit of {}", after.name, thousands(held_users), thousands(limits.users.in_force.unwrap_or(0))));
    }
    if limits.contacts.in_force.is_some_and(|limit| contacts > limit) {
        over.push("contacts");
        words.push(format!("{} has {} Contacts, more than its limit of {}", after.name, thousands(contacts), thousands(limits.contacts.in_force.unwrap_or(0))));
    }
    Ok(json!({
        "id": after.id,
        "limits": limits.to_json(),
        "used": { "users": seats.users, "invitations": seats.waiting, "contacts": contacts },
        "overLimit": over,
        "message": if words.is_empty() { Value::Null } else { json!(format!("{}. The ones it has stay; new ones are refused until it is under the limit.", words.join("; "))) },
    }))
}

fn limits_tool() -> Tool {
    account_tool(Tool {
        name: "clients.limits.set",
        for_agencies: true,
        title: "Set a Sub-account's User and Contact limits",
        description: "Sets a Sub-account's own User limit and Contact limit, each a whole number from 1. Its own limit wins over its Client plan's, higher or lower, and holds with no plan too; null removes it, so the Sub-account follows its Client plan again (or has no limit). A field left out stays as it is. A limit below what it holds now is set all the same: its Users and Contacts stay and new ones are refused, and the output says so (overLimit, message). Users count with the invitations still waiting. Undo puts the limits back.",
        input: z::object([("id", id()), ("users", limit_in()), ("contacts", limit_in())]),
        output: z::object([
            ("id", id()),
            ("limits", z::object([("users", limit_parts()), ("contacts", limit_parts())])),
            ("used", z::object([("users", z::number().int()), ("invitations", z::number().int()), ("contacts", z::number().int())])),
            ("overLimit", z::array(z::enumeration(&["users", "contacts"]))),
            ("message", z::string().nullable()),
        ]),
        principals: madops_base::record::PRINCIPALS.to_vec(),
        tables: vec!["client_settings"],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::Edit),
        examples: vec![json!({ "id": EXAMPLE_ID, "users": 5 }), json!({ "id": EXAMPLE_ID, "contacts": 10_000, "users": null })],
        handler: handler(limits_set),
        ..defaults()
    })
}

async fn pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = text(&input, "id").unwrap_or_default().to_owned();
    let before = load_client(db, &id, LoadOptions { lock: true, trash: false }).await?;
    if before.paused_at.is_some() {
        return Ok(kept(&ctx, client_out(&before)));
    }
    refuse_own_business(&before)?;
    running_ads::settle(&ctx, Whose::SubAccounts(std::slice::from_ref(&id)), &input, "paused").await?;
    let at = iso_ms(ctx.now());
    Ok(client_out(&change_client(&ctx, db, &id, |c| Ok(ClientState { paused_at: Some(at), ..state_of(c) }), false).await?))
}

fn example() -> Value {
    json!({ "id": EXAMPLE_ID })
}

fn pause_tool() -> Tool {
    account_tool(Tool {
        name: "clients.pause",
        title: "Pause a Sub-account",
        description: "Pauses a Sub-account: its own staff are signed out and its sends stop, while Account staff can still open it. Nothing is deleted. While Ad campaigns made here still run, runningAds says whether they are paused first; without it the pause is refused and names them. clients.resume starts it again, and resumes no ad.",
        input: z::object([("id", id()), ("runningAds", running_ads::choice())]),
        output: client(),
        tables: vec!["client_settings"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: permission("clients", RoleAction::Edit),
        includes: vec![running_ads::RUNNING, running_ads::PAUSE[0], running_ads::PAUSE[1], running_ads::PAUSE[2]],
        nested_authority: Some(true),
        examples: vec![example()],
        handler: handler(pause),
        ..defaults()
    })
}

async fn resume(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = text(&input, "id").unwrap_or_default().to_owned();
    if one(db, "SELECT 1 FROM accounts WHERE id = tenancy.account_id() AND closed_at IS NOT NULL", &[]).await?.is_some() {
        return Err(invalid("id", "The Account is closed; reopen it before resuming its Sub-accounts.").into());
    }
    let before = load_client(db, &id, LoadOptions { lock: true, trash: false }).await?;
    if before.paused_at.is_none() {
        return Ok(kept(&ctx, client_out(&before)));
    }
    require_plan_room(&ctx, "id").await?;
    Ok(client_out(&change_client(&ctx, db, &id, |c| Ok(ClientState { paused_at: None, ..state_of(c) }), false).await?))
}

fn resume_tool() -> Tool {
    account_tool(Tool {
        name: "clients.resume",
        title: "Resume a paused Sub-account",
        description: "Starts a paused Sub-account again: its staff can sign in and its sends run. Refused when the Account's Plan has no room for one more open Sub-account.",
        input: z::object([("id", id())]),
        output: client(),
        tables: vec!["client_settings"],
        includes: vec![BILLING_ROOM],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::Edit),
        examples: vec![example()],
        handler: handler(resume),
        ..defaults()
    })
}

fn purge_at(deleted_at: &str) -> String {
    iso_ms(date_parse(deleted_at).unwrap_or(0) + TRASH_DAYS * DAY_MS)
}

async fn still_paying(db: &Db, id: &str, name: &str) -> Result<Option<ToolError>, Error> {
    let plan = one(
        db,
        "SELECT 1 FROM plan_subscriptions WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND status = ANY ($2::text[])",
        &[Param::from(id), Param::array(&RUNNING_SUBSCRIPTION)],
    )
    .await?;
    if plan.is_some() {
        return Ok(Some(invalid("id", format!("{name} has an active Client plan subscription; cancel the subscription first."))));
    }
    Ok(running_products(db, Some(id)).await?.first().map(|(_, products)| {
        let what = if products.len() > 1 { "active subscriptions to the resold products" } else { "an active subscription to the resold product" };
        let end = if products.len() > 1 { "the subscriptions" } else { "the subscription" };
        invalid("id", format!("{name} has {what} {}; cancel {end} under Reselling first.", products.join(", "))).with_next(CANCEL_FOR_CLIENT)
    }))
}

pub(super) async fn still_runs(ctx: &Ctx, db: &Db, id: &str) -> Result<Option<String>, Error> {
    let before = load_client(db, id, LoadOptions { lock: true, trash: false }).await?;
    match still_paying(db, id, &before.name).await? {
        Some(paying) => Ok(Some(paying.message)),
        None => running_ads::still(ctx, Whose::SubAccounts(&[id.to_owned()])).await,
    }
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = text(&input, "id").unwrap_or_default().to_owned();
    let before = load_client(db, &id, LoadOptions { lock: true, trash: true }).await?;
    if let Some(deleted_at) = &before.deleted_at {
        return Ok(kept(&ctx, with_fields(client_out(&before), [("purgeAt", json!(purge_at(deleted_at)))])));
    }
    if madops_base::shared::js::trim(text(&input, "confirmName").unwrap_or_default()) != before.name {
        return Err(invalid("confirmName", format!("Type the Sub-account's name, {}, to delete it.", before.name)).into());
    }
    if let Some(paying) = still_paying(db, &id, &before.name).await? {
        return Err(paying.into());
    }
    refuse_own_business(&before)?;
    running_ads::settle(&ctx, Whose::SubAccounts(std::slice::from_ref(&id)), &input, "deleted").await?;
    let after = to_trash(&ctx, db, &id).await?;
    let at = after.deleted_at.as_deref().map(purge_at);
    Ok(with_fields(client_out(&after), [("purgeAt", json!(at))]))
}

pub(super) async fn to_trash(ctx: &Ctx, db: &Db, id: &str) -> Result<ClientRow, Error> {
    super::accounts::withdraw_open(ctx, db, id).await?;
    ctx.tools().call_with(BOOKINGS_FREED, json!({}), at_sub(id, Some("bookings-freed"))).await?;
    let now = iso_ms(database_now(db).await?);
    change_client(
        ctx,
        db,
        id,
        |c| {
            let paused_at = c.paused_at.clone().or_else(|| Some(now.clone()));
            Ok(ClientState { deleted_at: Some(now.clone()), paused_at, ..state_of(c) })
        },
        true,
    )
    .await
}

fn remove_tool() -> Tool {
    account_tool(Tool {
        name: "clients.delete",
        title: "Delete a Sub-account to the trash",
        description: "Moves a Sub-account to the Account's trash and pauses it; it is purged 90 days later unless restored, and the phone numbers bought or moved here are given up for good then. confirmName must be its name. A Sub-account with an active subscription to a Client plan or a resold product is refused until it is cancelled (client-plans.cancel; reselling.cancel in the Sub-account). Its open handover offer ends, and whoever it was made to is told. While Ad campaigns made here still run, runningAds says whether they are paused first; without it the deletion is refused and names them. Restoring resumes none.",
        input: z::object([("id", id()), ("confirmName", z::string()), ("runningAds", running_ads::choice())]),
        output: client().extend([("purgeAt", instant().nullable())]),
        tables: vec!["client_settings", "handovers"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity::always(SensitiveKind::BulkDelete)),
        permission: permission("clients", RoleAction::Delete),
        includes: vec![BOOKINGS_FREED, running_ads::RUNNING, running_ads::PAUSE[0], running_ads::PAUSE[1], running_ads::PAUSE[2]],
        nested_authority: Some(true),
        examples: vec![json!({ "id": EXAMPLE_ID, "confirmName": "Cedar" })],
        handler: handler(remove),
        ..defaults()
    })
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = text(&input, "id").unwrap_or_default().to_owned();
    let before = load_client(db, &id, LoadOptions { lock: true, trash: true }).await?;
    if before.deleted_at.is_none() {
        return Ok(kept(&ctx, client_out(&before)));
    }
    if past_restoring(db, &id).await? {
        return Err(not_found().into());
    }
    let at = iso_ms(ctx.now());
    let restored = change_client(
        &ctx,
        db,
        &id,
        |c| {
            let paused_at = c.paused_at.clone().or(Some(at));
            Ok(ClientState { deleted_at: None, paused_at, ..state_of(c) })
        },
        true,
    )
    .await?;
    ctx.tools().call_with(BOOKINGS_CHECK, json!({ "restored": true }), at_sub(&id, Some("bookings-check"))).await?;
    Ok(client_out(&restored))
}

fn restore_tool() -> Tool {
    account_tool(Tool {
        name: "clients.restore",
        title: "Restore a Sub-account from the trash",
        description: "Brings a trashed Sub-account back whole, still paused; resume it to start it again. Its appointments hold their Users' time again: where one now overlaps an appointment another Sub-account made meanwhile, the restore still goes through and the Sub-account gets one Needs attention item naming each such appointment.",
        input: z::object([("id", id())]),
        output: client(),
        tables: vec!["client_settings"],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::Delete),
        includes: vec![BOOKINGS_CHECK],
        nested_authority: Some(true),
        examples: vec![example()],
        handler: handler(restore),
        ..defaults()
    })
}

async fn purge(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut left = give_up_numbers(&ctx).await?;
    left.waiting.extend(end_before_purge(&ctx).await?);
    if let CallResult::Err(error) = ctx.tools().call(SLICE_CLOSE, json!({ "inTrashDays": TRASH_DAYS })).await? {
        if error.code != ErrorCode::UnknownTool {
            return Err(error.into());
        }
    }
    let purged = madops_base::kit::purge_deleted_sub_accounts(db_of(&ctx)?, PURGE_BATCH, &left.waiting).await?;
    if purged == 0 {
        return left.stuck().map_or_else(|| Ok(kept_unless_recorded(&ctx, json!({ "purged": 0 }))), Err);
    }
    ctx.activity.event(BusinessEventInput::new("clients.trash.purged", json_object(&json!({ "rows": purged }))));
    Ok(json!({ "purged": purged }))
}

fn purge_tool() -> Tool {
    account_tool(Tool {
        name: "clients.trash.purge",
        title: "Purge the Account's trashed Sub-accounts",
        description: "For the platform's timers only: the Sub-accounts 90 days or more in this Account's trash, by the database's clock, are purged for good with all their data in every module, 5000 rows a run, each once its phone numbers are given up at the carrier (phone-numbers.give-up) and its Client plan and resold products ended at the payment provider; only the financial records and opt-outs the law requires stay. Nothing purged can be restored.",
        input: due_event(),
        output: z::object([("purged", z::number().int().nonnegative())]),
        tables: vec!["sub_accounts", "client_settings"],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: permission("clients", RoleAction::Delete),
        includes: vec![SLICE_CLOSE, GIVE_UP_NUMBERS],
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": "clients.trash-purge",
            "recordKind": null,
            "recordId": null,
            "data": {},
            "activityId": null,
            "occurredAt": "2027-01-04T09:00:00.000Z",
        })],
        handler: handler(purge),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        open_business_tool(),
        create_tool(),
        update_tool(),
        get_tool(),
        list_tool(),
        trash_names_tool(),
        time_zone_tool(),
        export_tool(),
        lock_tool(),
        tag_tool(true),
        tag_tool(false),
        features_tool(),
        limits_tool(),
        pause_tool(),
        resume_tool(),
        remove_tool(),
        restore_tool(),
        purge_tool(),
    ]
}

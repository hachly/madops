// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::identity::crypto::sha256_hex;
use madops_base::identity::{ACCOUNT_STAFF_BRAND, APP_HOST_ORDER};
use madops_base::ids::{is_uuid, new_id};
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::attempts::{AttemptRule, define_attempt_limit};
use madops_base::kit::{SubAccountMoveError, database_now, move_sub_account, offer_sub_account_move, purge_closed_account};
use madops_base::record::running_ads::{self, Whose};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{EXAMPLE_ID, Place, TRASH_DAYS, db_of, invalid, json_object, kept, lock_key, not_found, one, rows};
use madops_base::seams::engine::due_event;
use madops_base::shared::email::normalise_email;
use madops_base::shared::person_name::{one_line, quote};
use madops_base::tenant::{PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, AttemptLimit, Permission, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, ToolScope, UndoRule, handler};
use madops_base::typed_secrets::not_a_guess;
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use super::clients::{still_runs, to_trash};
use super::creating::{signup_hosts, visitor};
use super::plans::HANDOVER_PROVIDER_END;
use super::reselling::{end_before_purge, running_products};
use super::text;
use crate::plan_store::RUNNING_SUBSCRIPTION;
use crate::services::platform_of;
use crate::shapes::{account_state, account_tool, defaults, handover, handover_preview, id, instant};
use crate::store::{
    ACCOUNT_KIND, BILLING_ROOM, BOOKINGS_FREED, ClientOrder, DAY_MS, LoadOptions, PURGE_DAYS, all_clients, is_owner, is_sub_account_owner, load, load_client, log_client,
    no_room, require_owner, state_of, write_client,
};

pub const HANDOVER_KIND: &str = "handover";
const HANDOVER_NOTICE: &str = "handover.requested";
const HANDOVER_DAYS: i64 = 14;

const WALLET_NOTICE: &str = "Money left in the Wallet is not refunded when the Account closes.";

struct AccountRow {
    name: String,
    line: AccountLine,
    version: i64,
}

#[derive(Clone, Debug)]
struct AccountLine {
    closed_at: Option<String>,
    purge_at: Option<String>,
    handovers_locked: bool,
}

impl AccountLine {
    fn to_json(&self) -> Value {
        json!({ "closedAt": self.closed_at, "purgeAt": self.purge_at, "handoversLocked": self.handovers_locked })
    }
}

async fn load_account(db: &Db, lock: bool) -> Result<AccountRow, Error> {
    if lock {
        db.query("SELECT pg_advisory_xact_lock(hashtextextended('account_state:' || tenancy.account_id()::text, 0))", &[]).await?;
        db.query("SELECT 1 FROM account_state WHERE account_id = tenancy.account_id() FOR UPDATE", &[]).await?;
    }
    let row = one(
        db,
        "SELECT a.name, a.closed_at, CASE WHEN a.closed_at IS NULL THEN NULL ELSE s.purge_at END AS purge_at, s.handovers_locked, s.version::text AS version
       FROM accounts a LEFT JOIN account_state s ON s.account_id = a.id WHERE a.id = tenancy.account_id()",
        &[],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    Ok(AccountRow {
        name: row.string("name"),
        line: AccountLine { closed_at: row.ms("closed_at").map(iso_ms), purge_at: row.ms("purge_at").map(iso_ms), handovers_locked: row.bool("handovers_locked").unwrap_or(false) },
        version: row.i64("version").unwrap_or(0),
    })
}

async fn write_account(db: &Db, s: &AccountLine) -> Result<i64, Error> {
    db.query("SELECT account_set_closed($1::timestamptz)", &[Param::from(s.closed_at.clone())]).await?;
    db.query("INSERT INTO account_state (account_id) VALUES (tenancy.account_id()) ON CONFLICT DO NOTHING", &[]).await?;
    let row = one(
        db,
        "UPDATE account_state SET closed_at = $1, purge_at = $2, handovers_locked = $3, version = version + 1 WHERE account_id = tenancy.account_id() RETURNING version::text AS version",
        &[Param::from(s.closed_at.clone()), Param::from(s.purge_at.clone()), Param::from(s.handovers_locked)],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

fn log_account(ctx: &Ctx, before: &AccountRow, after: &AccountLine, version: i64) {
    let mut line = ChangeLine::new(ACCOUNT_KIND, ctx.tenant.account_id.as_str(), Some(json_object(&before.line.to_json())), Some(json_object(&after.to_json())), Some(before.version), version);
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
}

pub struct AccountUndo;

#[async_trait]
impl RecordUndoTarget for AccountUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("account".to_owned(), RoleAction::ManageSettings))
    }

    fn owner(&self) -> bool {
        true
    }

    async fn lock_version(&self, db: &Db, _place: &Place, _id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM account_state WHERE account_id = tenancy.account_id() FOR UPDATE", &[]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, _id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let text_of = |k: &str| state.get(k).and_then(Value::as_str).map(str::to_owned);
        let s = AccountLine { closed_at: text_of("closedAt"), purge_at: text_of("purgeAt"), handovers_locked: state.get("handoversLocked") == Some(&Value::Bool(true)) };
        if s.closed_at.is_none() {
            let late = one(
                db,
                "SELECT a.name FROM accounts a JOIN account_state s ON s.account_id = a.id WHERE a.id = tenancy.account_id() AND a.closed_at IS NOT NULL AND s.purge_at <= clock_timestamp()",
                &[],
            )
            .await?;
            if let Some(late) = late {
                return Err(invalid("entryId", format!("More than {PURGE_DAYS} days have passed since {} closed, so it cannot be reopened.", late.string("name"))).into());
            }
        }
        Ok(Restored { version: write_account(db, &s).await?, ..Restored::default() })
    }
}

fn state_out(id: &str, name: &str, line: &AccountLine) -> Value {
    json!({ "id": id, "name": name, "closedAt": line.closed_at, "purgeAt": line.purge_at })
}

fn with_notice(state: Value) -> Value {
    let mut out = state.as_object().cloned().unwrap_or_default();
    out.insert("walletNotice".into(), json!(WALLET_NOTICE));
    Value::Object(out)
}

#[derive(Clone)]
struct HandoverRow {
    id: String,
    client_id: String,
    from_account_id: String,
    to_account_id: Option<String>,
    to_email: Option<String>,
    kind: String,
    status: String,
    preview: Value,
    version: i64,
    created_at: i64,
}

impl HandoverRow {
    fn of(r: &Row) -> Self {
        Self {
            id: r.string("id"),
            client_id: r.string("client_id"),
            from_account_id: r.string("from_account_id"),
            to_account_id: r.str("to_account_id"),
            to_email: r.str("to_email"),
            kind: r.string("kind"),
            status: r.string("status"),
            preview: r.value("preview"),
            version: r.i64("version").unwrap_or(0),
            created_at: r.ms("created_at").unwrap_or(0),
        }
    }

    fn out(&self, reader: &TenantContext) -> Map<String, Value> {
        let mut o = Map::new();
        o.insert("id".into(), json!(self.id));
        o.insert("subAccountId".into(), json!(self.client_id));
        o.insert("fromAccountId".into(), json!(self.from_account_id));
        o.insert("toAccountId".into(), json!(self.to_account_id));
        o.insert("toEmail".into(), json!(self.to_email));
        o.insert("kind".into(), json!(self.kind));
        o.insert("status".into(), json!(self.status));
        let offering = reader.sub_account_id.is_none() && reader.account_id == self.from_account_id;
        o.insert("preview".into(), if offering { self.preview.clone() } else { taking_over(reader.sub_account_id.is_none()) });
        o.insert("createdAt".into(), json!(iso_ms(self.created_at)));
        o.insert("expiresAt".into(), json!((self.status == "open").then(|| iso_ms(self.expires_at()))));
        o
    }

    fn expires_at(&self) -> i64 {
        self.created_at + HANDOVER_DAYS * DAY_MS
    }

    fn with_status(&self, status: &str) -> Self {
        Self { status: status.to_owned(), ..self.clone() }
    }
}

const HANDOVER_COLUMNS: &str = "id, client_id, from_account_id, to_account_id, to_email, kind, status, preview, version::text AS version, created_at";

async fn load_handover(db: &Db, id: &str, lock: bool) -> Result<HandoverRow, Error> {
    let row = one(
        db,
        &format!("SELECT {HANDOVER_COLUMNS} FROM handovers
      WHERE account_id = tenancy.account_id() AND id = $1 {}", if lock { "FOR UPDATE" } else { "" }),
        &[Param::from(id)],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    Ok(HandoverRow::of(&row))
}

fn log_handover(ctx: &Ctx, h: &HandoverRow, status: Option<&str>, version: i64) {
    let state = |s: &str| json_object(&json!({ "subAccountId": h.client_id, "fromAccountId": h.from_account_id, "toAccountId": h.to_account_id, "toEmail": h.to_email, "kind": h.kind, "status": s }));
    let mut line = ChangeLine::new(HANDOVER_KIND, h.id.as_str(), status.map(|_| state(&h.status)), Some(state(status.unwrap_or(&h.status))), status.map(|_| h.version), version);
    line.sub_account = LinePlace::of(ctx.tenant.sub_account_id.clone());
    ctx.activity.change(line);
}

fn refused<T>(done: Result<T, SubAccountMoveError>, path: &str) -> Result<T, Error> {
    done.map_err(|error| invalid(path, error.0).into())
}

pub struct HandoverUndo;

#[async_trait]
impl RecordUndoTarget for HandoverUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("clients".to_owned(), RoleAction::ManageSettings))
    }

    fn owner(&self) -> bool {
        true
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        lock_key(db, &[HANDOVER_KIND, id]).await?;
        let row = one(db, "SELECT version::text AS version FROM handovers WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = load_handover(db, id, true).await?;
        if !state.is_null() || now.status != "open" {
            return Err(invalid("entryId", "An offer that ended is not opened again. Send a new one.").into());
        }
        end_open(ctx, db, &now.client_id).await?;
        Ok(Restored { version: now.version + 1, ..Restored::default() })
    }
}

async fn end_open(ctx: Option<&Ctx>, db: &Db, client_id: &str) -> Result<Vec<HandoverRow>, Error> {
    let open: Vec<HandoverRow> = rows(
        db,
        &format!("SELECT {HANDOVER_COLUMNS} FROM handovers WHERE account_id = tenancy.account_id() AND from_account_id = account_id AND client_id = $1 AND status = 'open' ORDER BY id FOR UPDATE"),
        &[Param::from(client_id)],
    )
    .await?
    .iter()
    .map(HandoverRow::of)
    .collect();
    if open.is_empty() {
        return Ok(open);
    }
    one(db, "SELECT public.account_handover_withdraw($1) AS ended", &[Param::from(client_id)]).await?;
    let business = load_client(db, client_id, LoadOptions { lock: false, trash: true }).await?.name.clone();
    let from = load_account(db, false).await?.name;
    let now = database_now(db).await?;
    if let Some(ctx) = ctx {
        for row in open.iter().filter(|row| row.expires_at() > now) {
            tell(ctx, "handovers.cancelled", row, format!("{from} no longer offers you {business}"), "Nothing moved.".to_owned(), None);
        }
    }
    Ok(open)
}

pub(super) async fn withdraw_open(ctx: &Ctx, db: &Db, client_id: &str) -> Result<(), Error> {
    for row in end_open(Some(ctx), db, client_id).await? {
        log_handover(ctx, &row, Some("cancelled"), row.version + 1);
    }
    Ok(())
}

fn tell(ctx: &Ctx, event_type: &'static str, row: &HandoverRow, title: String, body: String, more: Option<Value>) {
    let mut data = Map::new();
    data.insert("handoverId".into(), json!(row.id));
    data.insert("kind".into(), json!(row.kind));
    data.insert("toAccountId".into(), json!(row.to_account_id));
    data.insert("tells".into(), json!({ "kind": HANDOVER_NOTICE, "title": title, "body": body, "recordId": row.id, "recordKind": HANDOVER_KIND }));
    if let Some(notify) = more {
        data.insert("notify".into(), notify);
    }
    let mut event = BusinessEventInput::new(event_type, data);
    event.record_kind = Some(HANDOVER_KIND.to_owned());
    event.record_id = Some(row.id.clone());
    ctx.activity.event(event);
}

async fn uninstall_resold(ctx: &Ctx, sub_account_id: &str, developer_app_ids: &[String]) -> Result<(), Error> {
    for developer_app_id in developer_app_ids {
        let place = NestedCallOptions { sub_account_id: Some(sub_account_id.to_owned()), ..NestedCallOptions::default() };
        let apps = match ctx.tools().call_with("apps.list", json!({ "developerAppId": developer_app_id }), place).await? {
            CallResult::Err(error) if error.code == ErrorCode::UnknownTool => return Ok(()),
            CallResult::Err(error) => return Err(error.into()),
            CallResult::Ok { data, .. } => data.get("apps").and_then(Value::as_array).cloned().unwrap_or_default(),
        };
        for app in apps {
            let app_id = app.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let options = NestedCallOptions { sub_account_id: Some(sub_account_id.to_owned()), key: Some(app_id.clone()), ..NestedCallOptions::default() };
            if let CallResult::Err(error) = ctx.tools().call_with("apps.uninstall", json!({ "id": app_id }), options).await? {
                if error.code != ErrorCode::NotFound {
                    return Err(error.into());
                }
            }
        }
    }
    Ok(())
}

fn preview() -> Value {
    json!({
        "moves": ["Contacts, Companies, Opportunities and every other Record, with their history", "Conversations and messages", "Calendars and appointments", "Workflows, sites and settings", "The Sub-account's own Users"],
        "stays": ["The offering Account's staff and their reach", "Rebilling settings and the Account's prices", "Client plan and resold product subscriptions, which end with the move", "Wallet money not settled with the client"],
    })
}

fn taking_over(into_own: bool) -> Value {
    json!({
        "moves": ["Contacts, with their history", "Messages", "Calendar and appointments", "Website, forms and Workflows", "The team"],
        "stays": [
            "The agency's people can no longer open it",
            "Your payments to the agency through this app end",
            if into_own { "From then on it runs on your own Plan" } else { "From then on it runs on the new Account's Plan" },
        ],
    })
}

const CLOSE_FINAL_TOOL: &str = "accounts.close.final";
const CLOSE_FINAL_EVENT: &str = "accounts.close-final";
const PURGE_BATCH: i64 = 5_000;
const PROMO_WRITE_OFF: &str = "wallet.promotional.write-off";
const WALLET_SETTLED: &str = "wallet.settled.get";
pub const GIVE_UP_NUMBERS: &str = "phone-numbers.give-up";

fn permission(module: &'static str, action: RoleAction) -> Permission {
    Permission { module, action }
}

fn forbidden_error(message: &str) -> Error {
    ToolError::new(ErrorCode::Forbidden, message).into()
}

#[derive(Default, serde::Deserialize)]
pub struct GivenUp {
    pub waiting: Vec<String>,
    pub refusal: Option<String>,
}

impl GivenUp {
    pub fn stuck(self) -> Option<Error> {
        self.refusal.map(|why| ToolError::new(ErrorCode::Internal, format!("Not purged yet, because the carrier has not ended {why}")).into())
    }
}

pub async fn give_up_numbers(ctx: &Ctx) -> Result<GivenUp, Error> {
    match ctx.tools().call(GIVE_UP_NUMBERS, json!({})).await? {
        CallResult::Ok { data, .. } => serde_json::from_value(data).map_err(|error| Error::other(error.to_string())),
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(GivenUp::default()),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn close(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    require_owner(db, &ctx.tenant, "close it").await?;
    let before = load_account(db, true).await?;
    if before.line.closed_at.is_some() {
        return Ok(kept(&ctx, with_notice(state_out(&ctx.tenant.account_id, &before.name, &before.line))));
    }
    if madops_base::shared::js::trim(text(&input, "confirmName").unwrap_or_default()) != before.name {
        return Err(invalid("confirmName", format!("Type the Account's name, {}, to close it.", before.name)).into());
    }
    let running: Vec<String> = RUNNING_SUBSCRIPTION.iter().map(|s| (*s).to_owned()).collect();
    let paying = rows(
        db,
        "SELECT s.name FROM plan_subscriptions p JOIN sub_accounts s ON s.id = p.sub_account_id AND s.account_id = p.account_id
          WHERE p.account_id = tenancy.account_id() AND p.status = ANY ($1::text[]) ORDER BY s.name",
        &[Param::array(&running)],
    )
    .await?;
    let resold = running_products(db, None).await?;
    let handing = rows(db, "SELECT client_id FROM handovers WHERE account_id = tenancy.account_id() AND (status = 'moving' OR (status = 'open' AND created_at > now() - make_interval(days => $1::int)))", &[Param::from(HANDOVER_DAYS)]).await?;
    if !paying.is_empty() || !resold.is_empty() || !handing.is_empty() {
        let mut parts = Vec::new();
        if !paying.is_empty() {
            parts.push(format!("cancel the Client plan subscriptions of {}", paying.iter().map(|p| p.string("name")).collect::<Vec<_>>().join(", ")));
        }
        if !resold.is_empty() {
            let each: Vec<_> = resold.iter().map(|(name, products)| format!("{} in {name}", products.join(" and "))).collect();
            parts.push(format!("cancel the subscriptions to the resold products {}", each.join(", ")));
        }
        if !handing.is_empty() {
            parts.push(format!("finish or withdraw {} handover{}", handing.len(), if handing.len() > 1 { "s" } else { "" }));
        }
        return Err(invalid("confirmName", format!("Before closing, {}.", parts.join(" and "))).into());
    }
    running_ads::settle(&ctx, Whose::Account, &input, "closed").await?;
    let now = database_now(db).await?;
    let after = AccountLine { closed_at: Some(iso_ms(now)), purge_at: Some(iso_ms(now + PURGE_DAYS * DAY_MS)), handovers_locked: before.line.handovers_locked };
    let version = write_account(db, &after).await?;
    log_account(&ctx, &before, &after, version);
    let clients: Vec<_> = all_clients(db, ClientOrder::Id, None).await?.into_iter().filter(|c| !c.operating_business && c.paused_at.is_none() && c.deleted_at.is_none()).collect();
    for c in &clients {
        let locked = load_client(db, &c.id, LoadOptions { lock: true, trash: false }).await?;
        let next = crate::store::ClientState { paused_at: Some(iso_ms(now)), ..state_of(&locked.state) };
        let v = write_client(db, &c.id, &next).await?;
        log_client(&ctx, &c.id, Some((&state_of(&locked.state), locked.version)), (Some(&next), v), true);
    }
    Ok(with_notice(state_out(&ctx.tenant.account_id, &before.name, &after)))
}

fn close_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.close",
        title: "Close the Account",
        description: "Closes the Account: every Sub-account pauses and its staff are signed out, and it is purged 30 days later unless reopened, when the phone numbers bought or moved here are given up for good too (one to keep is moved to another carrier before closing; a closed Account cannot do that). Only an Owner, typing the Account's name. Money left in the Wallet is not refunded. Running subscriptions to Client plans and resold products and unfinished handovers are refused until they end. While Ad campaigns made here still run, runningAds says whether they are paused first; without it the closing is refused and names them.",
        input: z::object([("confirmName", z::string()), ("runningAds", running_ads::choice())]),
        output: account_state().extend([("walletNotice", z::string())]),
        tables: vec!["account_state", "client_settings"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
        permission: permission("account", RoleAction::ManageSettings),
        includes: vec![running_ads::RUNNING, running_ads::PAUSE[0], running_ads::PAUSE[1], running_ads::PAUSE[2]],
        examples: vec![json!({ "confirmName": "Harbor" })],
        owner: true,
        handler: handler(close),
        ..defaults()
    })
}

async fn reopen(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    require_owner(db, &ctx.tenant, "reopen it").await?;
    let before = load_account(db, true).await?;
    if before.line.closed_at.is_none() {
        return Ok(kept(&ctx, state_out(&ctx.tenant.account_id, &before.name, &before.line)));
    }
    let past = match &before.line.purge_at {
        None => false,
        Some(at) => one(db, "SELECT $1::timestamptz <= clock_timestamp() AS past", &[Param::from(at.as_str())]).await?.and_then(|r| r.bool("past")) == Some(true),
    };
    if past {
        return Err(invalid("", format!("More than {PURGE_DAYS} days have passed since {} closed, so it cannot be reopened.", before.name)).into());
    }
    let after = AccountLine { closed_at: None, purge_at: None, handovers_locked: before.line.handovers_locked };
    let version = write_account(db, &after).await?;
    log_account(&ctx, &before, &after, version);
    Ok(state_out(&ctx.tenant.account_id, &before.name, &after))
}

fn reopen_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.reopen",
        title: "Reopen a closed Account",
        description: "Reopens a closed Account within 30 days of closing. Its Sub-accounts stay paused until resumed, and its Wallet balance is as it was. Only an Owner.",
        input: z::object([]),
        output: account_state(),
        tables: vec!["account_state"],
        action_class: ActionClass::Reversible,
        permission: permission("account", RoleAction::ManageSettings),
        examples: vec![json!({})],
        owner: true,
        handler: handler(reopen),
        ..defaults()
    })
}

async fn state(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load_account(db_of(&ctx)?, false).await?;
    Ok(state_out(&ctx.tenant.account_id, &row.name, &row.line))
}

fn state_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.state.get",
        title: "Read whether the Account is closed",
        description: "Use this to see whether the Account is closed: its name, when it was closed and when its data is purged (30 days after closing), both null while it is open. A closed Account's Owner can still read it, to reopen it with accounts.reopen before the purge.",
        input: z::object([]),
        output: account_state(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("account", RoleAction::View),
        examples: vec![json!({})],
        handler: handler(state),
        ..defaults()
    })
}

pub async fn close_is_final(db: &Db) -> Result<bool, Error> {
    let row = one(db, &format!("SELECT (closed_at <= now() - interval '{PURGE_DAYS} days') AS final FROM accounts WHERE id = tenancy.account_id()"), &[]).await?;
    Ok(row.and_then(|r| r.bool("final")) == Some(true))
}

async fn close_final(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    load_account(db, true).await?;
    if !close_is_final(db).await? {
        return Ok(kept(&ctx, json!({ "final": false, "purged": 0 })));
    }
    let left = give_up_numbers(&ctx).await?;
    if !left.waiting.is_empty() {
        return left.stuck().map_or_else(|| Ok(kept(&ctx, json!({ "final": true, "purged": 0 }))), Err);
    }
    if !end_before_purge(&ctx).await?.is_empty() {
        return Ok(json!({ "final": true, "purged": 0 }));
    }
    let owed = "SELECT coalesce((data->>'tries')::bigint, 0) AS tries FROM engine.scheduled_event WHERE account_id = tenancy.account_id() AND sub_account_id IS NULL AND tool = $1 ORDER BY 1 DESC LIMIT 1";
    match one(db, owed, &[Param::from(HANDOVER_PROVIDER_END)]).await?.map(|r| r.i64("tries").unwrap_or(0)) {
        None => {}
        Some(0) => return Ok(kept(&ctx, json!({ "final": true, "purged": 0 }))),
        Some(_) => return Err(ToolError::new(ErrorCode::Internal, "Not purged yet, because the payment provider has not confirmed that every subscription ended").into()),
    }
    let written = ctx.tools().call(PROMO_WRITE_OFF, json!({})).await?;
    let written_ok = match written {
        CallResult::Ok { .. } => true,
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => false,
        CallResult::Err(error) => return Err(error.into()),
    };
    let purged = purge_closed_account(db, PURGE_BATCH).await?;
    if purged > 0 {
        ctx.activity.event(BusinessEventInput::new("accounts.purged", json_object(&json!({ "rows": purged }))));
    } else if !written_ok {
        return Ok(kept(&ctx, json!({ "final": true, "purged": 0 })));
    }
    Ok(json!({ "final": true, "purged": purged }))
}

fn close_final_tool() -> Tool {
    account_tool(Tool {
        name: CLOSE_FINAL_TOOL,
        title: "Make an Account's close final",
        description: "For the platform's timers only: 30 days after an Account closed, when it can no longer be reopened, its phone numbers and A2P campaigns are given up at the carrier (phone-numbers.give-up) and its Client plans and resold products end at the payment provider (nothing is purged before both are done), its unspent promotional credit is written off (wallet.promotional.write-off) and all of its data is purged, in every module, stored files included, 5000 rows at a time; only the invoices, payments, the Wallet's ledger, consent and opt-out records the law requires stay, with its Owners' sign-in to read them. An Account reopened, or closed again later, is left alone.",
        input: due_event(),
        output: z::object([("final", z::boolean()), ("purged", z::number().int().nonnegative())]),
        tables: vec!["account_state", "records"],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: permission("account", RoleAction::ManageSettings),
        includes: vec![PROMO_WRITE_OFF, GIVE_UP_NUMBERS],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": CLOSE_FINAL_EVENT, "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" })],
        handler: handler(close_final),
        ..defaults()
    })
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_id = text(&input, "subAccountId").unwrap_or_default().to_owned();
    let to_account_id = text(&input, "toAccountId").map(str::to_owned);
    let to_email = match (text(&input, "email"), &to_account_id) {
        (Some(email), None) => Some(normalise_email(email).ok_or_else(|| invalid("email", format!("\"{email}\" is not an email address.")))?),
        (None, Some(_)) => None,
        _ => return Err(invalid("email", "Give the email address of whoever takes it over, or an Account's id, not both.").into()),
    };
    let kind = match &ctx.tenant.sub_account_id {
        None => {
            require_owner(db, &ctx.tenant, "offer a Sub-account to another Account").await?;
            "offer"
        }
        Some(sub) => {
            if *sub != sub_account_id {
                return Err(not_found().into());
            }
            if !is_sub_account_owner(db, &ctx.tenant).await? {
                return Err(forbidden_error("Only the Sub-account's Owner can ask to move it to another Account."));
            }
            let state = load_account(db, false).await?;
            if state.line.handovers_locked {
                return Err(forbidden_error(&format!("{} manages handovers of its Sub-accounts, so a move is theirs to offer; you can still export your data.", state.name)));
            }
            "request"
        }
    };
    let client = load(db, &sub_account_id).await?;
    if client.operating_business {
        return Err(invalid("subAccountId", "The agency\u{2019}s own business stays with its Account.").into());
    }
    if to_account_id.as_deref() == Some(ctx.tenant.account_id.as_str()) {
        return Err(invalid("toAccountId", format!("{} is this Account; name another Account.", ctx.tenant.account_id)).into());
    }
    lock_key(db, &[HANDOVER_KIND, &client.id]).await?;
    let open = one(
        db,
        "SELECT id::text AS id FROM handovers WHERE account_id = tenancy.account_id() AND client_id = $1 AND to_account_id::text IS NOT DISTINCT FROM $2 AND to_email IS NOT DISTINCT FROM $4 AND kind = $3 AND status = 'open'",
        &[Param::from(client.id.as_str()), Param::from(to_account_id.clone()), Param::from(kind), Param::from(to_email.clone())],
    )
    .await?;
    if let Some(open) = open {
        return Ok(kept(&ctx, Value::Object(load_handover(db, &open.string("id"), false).await?.out(&ctx.tenant))));
    }
    let (from, business) = (one_line(&load_account(db, false).await?.name), one_line(&client.name));
    let own = rows(db, "SELECT r.user_id::text AS id, lower(u.email) AS email FROM account_user_roles r JOIN users u ON u.account_id = r.account_id AND u.id = r.user_id WHERE r.account_id = tenancy.account_id() AND r.built_in = 'owner'", &[]).await?;
    if to_email.is_some() && own.iter().any(|o| o.str("email") == to_email) {
        return Err(invalid("email", format!("That is an Owner of {from}. Give the address of whoever takes {business} over.")).into());
    }
    let open = one(db, "SELECT 1 FROM handovers WHERE account_id = tenancy.account_id() AND client_id = $1 AND status = 'open' AND kind = 'offer'", &[Param::from(client.id.as_str())]).await?;
    if kind == "request" && open.is_some() {
        return Err(invalid("subAccountId", format!("{from} is already handing {business} over. Ask them to withdraw that first.")).into());
    }
    withdraw_open(&ctx, db, &client.id).await?;
    let id = new_id();
    let made = one(
        db,
        "SELECT public.account_handover_open($1, $2, $3, $4, $5, $6) AS ok",
        &[Param::from(id.as_str()), Param::from(client.id.as_str()), Param::from(to_account_id.clone()), Param::from(kind), Param::from(stringify(&preview())), Param::from(to_email)],
    )
    .await?;
    match made.and_then(|r| r.bool("ok")) {
        Some(true) => {}
        Some(false) => return Err(invalid("toAccountId", format!("There is no Account {}.", to_account_id.unwrap_or_default())).into()),
        None => return Err(invalid("subAccountId", format!("{business} is no longer in {from}: its handover was just accepted.")).into()),
    }
    if let Some(to) = &to_account_id {
        refused(offer_sub_account_move(db, &client.id, to).await?, "toAccountId")?;
    }
    let row = load_handover(db, &id, false).await?;
    log_handover(&ctx, &row, None, 1);
    let owners: Vec<String> = if kind == "request" { own.iter().map(|o| o.string("id")).collect() } else { Vec::new() };
    let notify = (!owners.is_empty()).then(|| {
        json!({
            "userIds": owners,
            "kind": HANDOVER_NOTICE,
            "title": format!("{business} asks to move to another Account"),
            "body": "If it moves, runs of your agency's own Workflows end there, and their history goes. Withdraw the request from the handover, or lock handovers to keep moves yours",
            "recordId": id,
            "recordKind": HANDOVER_KIND,
        })
    });
    let title = if kind == "offer" { format!("{from} offers you {business}") } else { format!("{business} asks to move to your Account") };
    tell(&ctx, "handovers.started", &row, title, format!("It moves from {from} once you accept it. See what moves, then accept or decline it."), notify);
    Ok(Value::Object(row.out(&ctx.tenant)))
}

fn start_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.start",
        for_agencies: true,
        title: "Offer a Sub-account to another Account",
        description: "The Account's Owner hands a Sub-account over, or the Sub-account's own Owner asks to move it (unless the Account locked handovers). Give the email address of whoever takes it over: the offer is theirs alone. They get a link, sign in with that address or make their own Account with it, see what moves and what stays, and accept. toAccountId offers it to a known Account instead, which sees it in its handovers. An offer works for 14 days; a Sub-account has one at a time, so a new one ends the one before. Nothing moves before it is accepted; then runs of the Account's own Workflows in it end, and their history goes.",
        input: z::object([("subAccountId", id()), ("email", z::string().optional()), ("toAccountId", id().optional())]),
        output: handover(),
        scope: ToolScope::Either,
        tables: vec!["handovers"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
        permission: permission("clients", RoleAction::View),
        examples: vec![json!({ "subAccountId": EXAMPLE_ID, "email": "pat@example.com" })],
        handler: handler(start),
        ..defaults()
    })
}

enum Seen {
    All,
    RequestsOf(String),
    Nothing,
}

impl Seen {
    async fn by(db: &Db, tenant: &TenantContext) -> Result<Self, Error> {
        Ok(match &tenant.sub_account_id {
            None if is_owner(db, tenant).await? => Self::All,
            Some(sub) if is_sub_account_owner(db, tenant).await? => Self::RequestsOf(sub.clone()),
            _ => Self::Nothing,
        })
    }

    fn holds(&self, row: &HandoverRow) -> bool {
        match self {
            Self::All => true,
            Self::RequestsOf(sub) => row.client_id == *sub && row.kind == "request",
            Self::Nothing => false,
        }
    }
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = load_handover(db, text(&input, "id").unwrap_or_default(), false).await?;
    if !Seen::by(db, &ctx.tenant).await?.holds(&row) {
        return Err(not_found().into());
    }
    if row.status == "cancelled" && row.to_account_id.as_deref() == Some(ctx.tenant.account_id.as_str()) {
        return Err(not_found().into());
    }
    Ok(Value::Object(row.out(&ctx.tenant)))
}

fn get_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.get",
        title: "Read a handover",
        description: "A handover and its preview of what moves and what stays. Either side's Owner reads it, and the Sub-account's Owner a request of theirs; nobody else. A withdrawn offer is gone for the receiving side.",
        input: z::object([("id", id())]),
        output: handover(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..defaults()
    })
}

fn ask_to_end(ctx: &Ctx) -> Result<(), Error> {
    if ctx.not_by_a_person() && !ctx.approved {
        return Err(NeedsPerson { kind: SensitiveKind::Permanent, message: "An offer that ended is not opened again, so a person must approve it.".to_owned(), count: None, cost: None, later: false }.into());
    }
    Ok(())
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    lock_key(db, &[HANDOVER_KIND, id]).await?;
    if let Some(offer) = offers(db).await?.into_iter().find(|o| o.row.id == id) {
        ask_to_end(&ctx)?;
        return decline(&ctx, db, &offer).await;
    }
    let seen = Seen::by(db, &ctx.tenant).await?;
    if matches!(seen, Seen::Nothing) {
        return Err(forbidden_error("Only an Owner of either Account withdraws or declines a handover, or the Sub-account's Owner a request of theirs."));
    }
    let row = load_handover(db, id, true).await?;
    if !seen.holds(&row) {
        return Err(not_found().into());
    }
    if row.status == "accepted" || row.status == "moving" {
        return Err(invalid("id", "This handover was already accepted.").into());
    }
    if row.status == "cancelled" {
        return Ok(kept(&ctx, Value::Object(row.out(&ctx.tenant))));
    }
    if row.from_account_id != ctx.tenant.account_id {
        return Err(invalid("id", "This handover is no longer open.").into());
    }
    ask_to_end(&ctx)?;
    withdraw_open(&ctx, db, &row.client_id).await?;
    Ok(Value::Object(row.with_status("cancelled").out(&ctx.tenant)))
}

async fn said_of(db: &Db, input: &Value) -> Result<Option<(String, String, bool)>, Error> {
    let found = one(db, "SELECT sub_account_name, from_account_name, offered_here FROM public.account_handover_said($1)", &[Param::from(text(input, "id"))]).await?;
    Ok(found.map(|r| (quote(&r.string("sub_account_name")), quote(&r.string("from_account_name")), r.bool("offered_here") == Some(true))))
}

async fn cancel_said(input: Value, ctx: Ctx) -> Result<Option<String>, Error> {
    let said = said_of(db_of(&ctx)?, &input).await?;
    Ok(said.map(|(business, from, here)| format!("{} the offer of {business} from {from}", if here { "Decline" } else { "Withdraw" })))
}

async fn decline(ctx: &Ctx, db: &Db, offer: &Offer) -> Result<Value, Error> {
    let row = &offer.row;
    if answer(db, &row.id, false, None).await? != "declined" {
        return Err(offer_gone());
    }
    log_handover(ctx, row, Some("cancelled"), row.version + 1);
    tell(ctx, "handovers.declined", row, format!("{} declined {}", who_answers(db, row).await?, offer.sub_account), "Nothing moved. To offer it again, send a new offer.".to_owned(), None);
    Ok(Value::Object(row.with_status("cancelled").out(&ctx.tenant)))
}

fn cancel_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.cancel",
        title: "Withdraw or decline a handover",
        description: "The offering side withdraws an open offer, or whoever it was made to declines it; nothing moves, and the other side is told. The offering Account's Owner, the Sub-account's Owner for a request of theirs, or the receiver. An offer that ended is not opened again: send a new one.",
        input: z::object([("id", id())]),
        output: handover(),
        scope: ToolScope::Either,
        tables: vec!["handovers"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An offer that ended is not opened again; the Account that made it sends a new one."),
        takes_away: TakesAway::Yes,
        sensitive: Some(Sensitivity { agents_only: true, agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::Permanent) }),
        permission: permission("clients", RoleAction::View),
        any_role: true,
        examples: vec![json!({ "id": EXAMPLE_ID })],
        sentence: Some(Arc::new(|input, ctx| Box::pin(cancel_said(input, ctx)))),
        handler: handler(cancel),
        ..defaults()
    })
}

async fn lock_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    require_owner(db, &ctx.tenant, "lock handovers").await?;
    let locked = input.get("locked") == Some(&Value::Bool(true));
    let before = load_account(db, true).await?;
    if before.line.handovers_locked == locked {
        return Ok(kept(&ctx, json!({ "locked": locked })));
    }
    let after = AccountLine { handovers_locked: locked, ..before.line.clone() };
    let version = write_account(db, &after).await?;
    log_account(&ctx, &before, &after, version);
    Ok(json!({ "locked": locked }))
}

fn lock_set_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.lock.set",
        for_agencies: true,
        title: "Lock or unlock handovers",
        description: "Locked, a Sub-account's own Owner cannot ask to move it to another Account; the Account's Owner still can offer it, and its data export stays open.",
        input: z::object([("locked", z::boolean())]),
        output: z::object([("locked", z::boolean())]),
        tables: vec!["account_state"],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::ManageSettings),
        examples: vec![json!({ "locked": true })],
        owner: true,
        handler: handler(lock_set),
        ..defaults()
    })
}

async fn lock_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(json!({ "locked": load_account(db_of(&ctx)?, false).await?.line.handovers_locked }))
}

fn lock_get_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.lock.get",
        for_agencies: true,
        title: "Read whether handovers are locked",
        description: "Whether a Sub-account's own Owner may ask to move it to another Account: locked, only the Account's Owner offers handovers.",
        input: z::object([]),
        output: z::object([("locked", z::boolean())]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::View),
        examples: vec![json!({})],
        handler: handler(lock_get),
        ..defaults()
    })
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let own = match Seen::by(db, &ctx.tenant).await? {
        Seen::All => None,
        Seen::RequestsOf(sub) => Some(sub),
        Seen::Nothing => return Err(forbidden_error("Only an Owner reads handovers.")),
    };
    let found = rows(
        db,
        &format!(
            "SELECT {HANDOVER_COLUMNS} FROM handovers
          WHERE account_id = tenancy.account_id()
            AND ($1::text IS NULL OR status = $1)
            AND ($2::uuid IS NULL OR client_id = $2)
            AND ($3::uuid IS NULL OR (client_id = $3 AND kind = 'request'))
            AND NOT (status = 'cancelled' AND account_id <> from_account_id)
          ORDER BY created_at DESC, id DESC LIMIT 500"
        ),
        &[Param::from(text(&input, "status")), Param::from(text(&input, "subAccountId")), Param::from(own)],
    )
    .await?;
    let handovers: Vec<HandoverRow> = found.iter().map(HandoverRow::of).collect();
    let ids: Vec<String> = handovers.iter().map(|h| h.id.clone()).collect();
    let named = rows(db, "SELECT id, sub_account_name, from_account_name, to_account_name FROM public.account_handover_names($1::uuid[])", &[Param::array(&ids)]).await?;
    let out: Vec<Value> = handovers
        .iter()
        .map(|h| {
            let n = named.iter().rev().find(|n| n.string("id") == h.id);
            let name = |k: &str| json!(n.and_then(|n| n.str(k)));
            let mut o = h.out(&ctx.tenant);
            o.insert("names".into(), json!({ "subAccount": name("sub_account_name"), "fromAccount": name("from_account_name"), "toAccount": name("to_account_name") }));
            Value::Object(o)
        })
        .collect();
    Ok(json!({ "handovers": out }))
}

fn list_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.list",
        title: "List handovers",
        description: "The Account's handovers, newest first: offers it made and offers made to it, with what moves and what stays and the Sub-account's and both Accounts' names. Either side's Owner reads them, and a Sub-account's Owner, from inside it, the requests to move it; a withdrawn offer is gone for the receiving side. status narrows them, such as to the open ones.",
        scope: ToolScope::Either,
        input: z::object([("status", z::enumeration(&["open", "moving", "accepted", "cancelled"]).optional()), ("subAccountId", id().optional())]),
        output: z::object([(
            "handovers",
            z::array(handover().extend([("names", z::object([("subAccount", z::string().nullable()), ("fromAccount", z::string().nullable()), ("toAccount", z::string().nullable())]))])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::View),
        examples: vec![json!({ "status": "open" }), json!({})],
        handler: handler(list),
        ..defaults()
    })
}

fn link_token() -> Schema {
    not_a_guess(z::string().min(1).max(200))
}

fn link_of(token: &str) -> Option<(&str, &str)> {
    token.split_once('.').filter(|(id, secret)| is_uuid(id) && !secret.is_empty())
}

fn offer_gone() -> Error {
    invalid("id", "This offer is no longer open. Ask whoever sent it for a new one.").into()
}

fn paused(business: &str, from: &str) -> Error {
    invalid("id", format!("{business} is paused. Ask {from} to resume it, then open this again.")).into()
}

struct Offer {
    row: HandoverRow,
    sub_account: String,
    from_account: String,
    here: bool,
}

async fn offers(db: &Db) -> Result<Vec<Offer>, Error> {
    let found = rows(db, &format!("SELECT {HANDOVER_COLUMNS}, sub_account_name, from_account_name, here FROM public.account_handover_offers()"), &[]).await?;
    Ok(found.iter().map(|r| Offer { row: HandoverRow::of(r), sub_account: one_line(&r.string("sub_account_name")), from_account: one_line(&r.string("from_account_name")), here: r.bool("here") == Some(true) }).collect())
}

async fn answer(db: &Db, id: &str, take: bool, secret: Option<&str>) -> Result<String, Error> {
    let said = one(db, "SELECT public.account_handover_answer($1, $2, $3) AS said", &[Param::from(id), Param::from(take), Param::from(secret)]).await?;
    Ok(said.and_then(|r| r.str("said")).unwrap_or_default())
}

async fn who_answers(db: &Db, row: &HandoverRow) -> Result<String, Error> {
    Ok(match &row.to_email {
        Some(email) => email.clone(),
        None => one_line(&load_account(db, false).await?.name),
    })
}

async fn names_of(ctx: &Ctx, id: &str) -> Result<(String, String), Error> {
    let platform = platform_of(ctx).ok_or_else(offer_gone)?;
    let params = [Param::from(id)];
    let found = platform
        .database
        .system(|whole| async move {
            one(&whole, "SELECT s.name AS business, a.name AS from_name FROM handovers h JOIN sub_accounts s ON s.id = h.client_id JOIN accounts a ON a.id = h.from_account_id WHERE h.id = $1 AND h.account_id = h.from_account_id", &params).await
        })
        .await?
        .ok_or_else(offer_gone)?;
    Ok((one_line(&found.string("business")), one_line(&found.string("from_name"))))
}

pub(super) async fn offered_to(ctx: &Ctx, email: &str) -> Result<Option<Value>, Error> {
    let Some(platform) = platform_of(ctx) else { return Ok(None) };
    let params = [Param::from(email)];
    let found = platform
        .database
        .system(|whole| async move {
            one(
                &whole,
                "SELECT s.name AS sub_account, a.name AS from_account FROM handovers h
                   JOIN sub_accounts s ON s.id = h.client_id AND s.account_id = h.from_account_id JOIN accounts a ON a.id = h.from_account_id
                  WHERE h.account_id = h.from_account_id AND h.to_email = $1 AND public.account_handover_standing(h.id) <> 'gone' ORDER BY h.created_at DESC LIMIT 1",
                &params,
            )
            .await
        })
        .await?;
    Ok(found.map(|r| json!({ "subAccount": one_line(&r.string("sub_account")), "fromAccount": one_line(&r.string("from_account")) })))
}

async fn offered(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let found = offers(db).await?;
    let sign_up = signup_hosts(&ctx).first().filter(|_| found.iter().any(|o| !o.here)).map(|host| format!("https://{host}/sign-up"));
    let full = if found.iter().any(|o| o.here) { no_room(&ctx).await? } else { None };
    let own = if full.is_some() { only_open(db).await?.filter(gives_way) } else { None };
    let replaces = json!(own.map(|own| json!({ "id": own.string("id"), "name": own.string("name") })));
    let mut out = Vec::new();
    for offer in found {
        out.push(json!({
            "id": offer.row.id,
            "kind": offer.row.kind,
            "subAccount": offer.sub_account,
            "fromAccount": offer.from_account,
            "preview": taking_over(true),
            "expiresAt": iso_ms(offer.row.expires_at()),
            "here": offer.here,
            "toEmail": offer.row.to_email,
            "noRoom": full.as_ref().filter(|_| offer.here),
            "replaces": if offer.here { replaces.clone() } else { Value::Null },
        }));
    }
    Ok(json!({ "offers": out, "signUpAt": sign_up }))
}

fn offered_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.offered",
        title: "List the handovers offered to you",
        description: "The open offers made to the signed-in User: to the email address they confirmed, wherever they work, or to the Account they own. Each says which business, from which Account, what they get and what changes, and until when it works. One with a toEmail is accepted from the link in its email. here is true when accepting puts it in this Account; otherwise they make an Account of their own at signUpAt with the same address first. noRoom says why this Account's Plan can't hold it too; replaces is then the business whose place it can take.",
        input: z::object([]),
        output: z::object([
            (
                "offers",
                z::array(z::object([
                    ("id", id()),
                    ("kind", z::enumeration(&["offer", "request"])),
                    ("subAccount", z::string()),
                    ("fromAccount", z::string()),
                    ("preview", handover_preview()),
                    ("expiresAt", instant()),
                    ("here", z::boolean()),
                    ("toEmail", z::string().nullable()),
                    ("noRoom", z::string().nullable()),
                    ("replaces", z::object([("id", id()), ("name", z::string())]).nullable()),
                ])),
            ),
            ("signUpAt", z::string().nullable()),
        ]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::View),
        caller_own: true,
        examples: vec![json!({})],
        handler: handler(offered),
        ..defaults()
    })
}

async fn signs_in_at(whole: &Db, email: &str) -> Result<Vec<String>, Error> {
    let found = rows(
        whole,
        &format!(
            "SELECT at.host FROM (
               SELECT DISTINCT ON (u.account_id) h.host, EXISTS (SELECT 1 FROM account_user_roles r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.built_in = 'owner') AS owns
                 FROM users u
                 JOIN accounts a ON a.id = u.account_id AND (a.closed_at IS NULL OR a.closed_at > now() - interval '{PURGE_DAYS} days')
                 JOIN brands b ON b.account_id = u.account_id
                 JOIN identity.hosts h ON h.account_id = b.account_id AND h.brand_id = b.id AND h.kind = 'app' AND h.removed_at IS NULL
                WHERE lower(u.email) = $1 AND public.account_confirmed_email_of(u.account_id, u.id::text) = $1 AND u.account_id IS DISTINCT FROM tenancy.install_account_id()
                  AND (u.reach = 'all' OR b.id IN ({ACCOUNT_STAFF_BRAND})
                       OR EXISTS (SELECT 1 FROM sub_accounts s JOIN user_reach r ON r.account_id = s.account_id AND r.sub_account_id = s.id WHERE s.account_id = u.account_id AND s.brand_id = b.id AND s.deleted_at IS NULL AND r.user_id = u.id))
                ORDER BY u.account_id, b.is_default DESC, b.id, {APP_HOST_ORDER}
             ) at ORDER BY at.owns DESC, at.host"
        ),
        &[Param::from(email)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("host")).collect())
}

async fn open_link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let gone = || Error::from(invalid("token", "This link no longer works. Ask whoever sent it for a new one."));
    let (id, secret) = text(&input, "token").and_then(link_of).ok_or_else(gone)?;
    let params = [Param::from(id), Param::from(sha256_hex(secret))];
    let platform = platform_of(&ctx).ok_or_else(gone)?;
    let found = platform
        .database
        .system(|whole| async move {
            let row = one(
                &whole,
                "SELECT h.id, h.created_at, h.to_email, public.account_email_in_use(h.to_email) AS in_use, public.account_handover_standing(h.id) AS standing, s.name AS sub_account, a.name AS from_account FROM handovers h
                   JOIN sub_accounts s ON s.id = h.client_id AND s.account_id = h.from_account_id
                   JOIN accounts a ON a.id = h.from_account_id
                  WHERE h.id = $1 AND h.account_id = h.from_account_id AND h.link_hash = $2",
                &params,
            )
            .await?;
            let Some(row) = row else { return Ok(None) };
            let hosts = signs_in_at(&whole, &row.string("to_email")).await?;
            Ok(Some((row, hosts)))
        })
        .await?;
    let (row, sign_in_at) = found.ok_or_else(gone)?;
    let (business, from) = (one_line(&row.string("sub_account")), one_line(&row.string("from_account")));
    match row.string("standing").as_str() {
        "open" => {}
        "paused" => return Err(paused(&business, &from)),
        _ => return Err(gone()),
    }
    let expires_at = row.ms("created_at").unwrap_or(0) + HANDOVER_DAYS * DAY_MS;
    let in_use = row.bool("in_use") == Some(true);
    let sign_up_at = signup_hosts(&ctx).first().filter(|_| !in_use).map(|host| format!("https://{host}/sign-up"));
    Ok(json!({ "id": row.string("id"), "subAccount": business, "fromAccount": from, "preview": taking_over(true), "expiresAt": iso_ms(expires_at), "signInAt": sign_in_at, "signUpAt": sign_up_at, "inUse": in_use }))
}

fn open_link_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.open",
        title: "Open a handover link",
        description: "Opens the link a handover email gave: which Sub-account is handed over, by which Account, what moves with it and what stays, and until when the offer works. The link only shows it: whoever has confirmed the address it was sent to accepts it with handovers.accept, its id and this token, as an Owner of the Account that takes it over. signInAt lists where that address signs in already, their own Account first; signUpAt is where it can make one, and inUse says that an Account already uses the address, so it can't.",
        input: z::object([("token", link_token())]),
        output: z::object([
            ("id", id()),
            ("subAccount", z::string()),
            ("fromAccount", z::string()),
            ("preview", handover_preview()),
            ("expiresAt", instant()),
            ("signInAt", z::array(z::string())),
            ("signUpAt", z::string().nullable()),
            ("inUse", z::boolean()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::View),
        principals: vec![PrincipalKind::Visitor, PrincipalKind::User],
        visitor: Some(visitor(Vec::new())),
        examples: vec![json!({ "token": "token-from-the-email" })],
        handler: handler(open_link),
        ..defaults()
    })
}

static LINK_AGAIN: LazyLock<AttemptLimit> = LazyLock::new(|| {
    define_attempt_limit(
        "handovers.link.again",
        "account",
        AttemptRule { slow_after: None, pause_after: 5, pause_ms: 3_600_000, quiet_ms: 3_600_000 },
        "refuse",
        "none",
        "We sent several emails already. Open the newest one, or try again in an hour.",
    )
});

async fn link_send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = text(&input, "id").unwrap_or_default();
    let offer = offers(db_of(&ctx)?).await?.into_iter().find(|o| o.row.id == id);
    let Some(email) = offer.and_then(|o| o.row.to_email) else { return Err(not_found().into()) };
    ctx.services.count_attempt(LINK_AGAIN.name, id).await?;
    let mut event = BusinessEventInput::new("handovers.link.asked", json_object(&json!({ "handoverId": id })));
    event.record_kind = Some(HANDOVER_KIND.to_owned());
    event.record_id = Some(id.to_owned());
    ctx.activity.event(event);
    Ok(json!({ "toEmail": email }))
}

fn link_send_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.link.send",
        title: "Send a handover link again",
        description: "Emails the link of an offer made to the signed-in User's confirmed address again, to that address, at most 5 times an hour. The link before it stops working.",
        input: z::object([("id", id())]),
        output: z::object([("toEmail", z::string())]),
        scope: ToolScope::Either,
        tables: vec!["activity_log"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An email that went cannot be called back."),
        permission: permission("clients", RoleAction::View),
        principals: vec![PrincipalKind::User],
        any_role: true,
        account_shared: vec!["id"],
        attempt_limits: vec![LINK_AGAIN.clone()],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(link_send),
        ..defaults()
    })
}

async fn only_open(db: &Db) -> Result<Option<Row>, Error> {
    let open = rows(
        db,
        "SELECT s.id, s.name,
                (a.kind = 'single-business' OR s.id = a.operating_business_id)
                AND NOT EXISTS (SELECT 1 FROM handovers h WHERE h.account_id = a.id AND h.to_account_id = a.id AND h.client_id = s.id AND h.status = 'accepted') AS gives_way
           FROM accounts a JOIN sub_accounts s ON s.account_id = a.id AND s.deleted_at IS NULL AND s.paused_at IS NULL
          WHERE a.id = tenancy.account_id() LIMIT 2",
        &[],
    )
    .await?;
    Ok(<[Row; 1]>::try_from(open).ok().map(|[only]| only))
}

fn gives_way(business: &Row) -> bool {
    business.bool("gives_way") == Some(true)
}

async fn make_room(ctx: &Ctx, db: &Db, handover: &str, replaces: Option<&str>) -> Result<bool, Error> {
    match (no_room(ctx).await?, replaces) {
        (None, None) => {}
        (None, Some(_)) => return Err(invalid("replaces", "Your Plan has room for it now, beside what you have.").into()),
        (Some(why), None) => return Err(invalid("plan", why).into()),
        (Some(why), Some(chosen)) => {
            let Some(stands) = only_open(db).await? else { return Err(invalid("plan", why).into()) };
            let (name, same) = (stands.string("name"), stands.string("id") == chosen);
            return match (gives_way(&stands), same) {
                (true, true) => {
                    if let Some(why) = still_runs(ctx, db, chosen).await? {
                        return Err(invalid("replaces", format!("{name} can't make room yet. {why} Pause or end what still runs, then accept again. Nothing moved.")).into());
                    }
                    take_place(db, handover).await?;
                    to_trash(ctx, db, chosen).await?;
                    Ok(true)
                }
                (true, false) => Err(invalid("replaces", format!("It can only take the place of {name}.")).into()),
                (false, false) => Err(invalid("replaces", format!("{name} already took its place.")).into()),
                (false, true) => Err(invalid("plan", why).into()),
            };
        }
    }
    if one(db, "SELECT 1 FROM accounts a JOIN sub_accounts s ON s.account_id = a.id AND s.deleted_at IS NULL WHERE a.id = tenancy.account_id() AND a.kind = 'single-business'", &[]).await?.is_some() {
        become_agency(ctx, db).await?;
    }
    Ok(false)
}

async fn take_place(db: &Db, handover: &str) -> Result<(), Error> {
    db.query("SELECT account_handover_becomes_own($1)", &[Param::from(handover)]).await?;
    Ok(())
}

async fn unconfirmed_mover(ctx: &Ctx, row: &HandoverRow) -> Result<Option<String>, Error> {
    let Some(platform) = platform_of(ctx) else { return Ok(None) };
    let params = [Param::from(row.client_id.as_str()), Param::from(row.from_account_id.as_str()), Param::from(ctx.tenant.account_id.as_str())];
    platform
        .database
        .system(|db| async move {
            let found = one(
                &db,
                "SELECT u.name FROM users f
                   JOIN users u ON u.email = f.email AND u.deactivated_at IS NULL AND (u.account_id = $3 OR (u.account_id = $2 AND u.id = f.id))
                   JOIN platform_objects o ON o.account_id = u.account_id AND o.kind = 'sign-in' AND o.deleted_at IS NULL AND o.data->>'what' = 'email-unconfirmed' AND o.data ? 'given' AND o.data->>'userId' = u.id::text
                  WHERE f.account_id = $2 AND f.deactivated_at IS NULL AND NOT EXISTS (SELECT 1 FROM account_user_roles r WHERE r.account_id = $2 AND r.user_id = f.id)
                    AND EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = $2 AND r.sub_account_id = $1 AND r.user_id = f.id)
                  LIMIT 1",
                &params,
            )
            .await?;
            Ok(found.map(|r| r.string("name")))
        })
        .await
}

async fn accept(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    if !is_owner(db, &ctx.tenant).await? {
        return Err(forbidden_error("Only the receiving Account's Owner accepts a handover."));
    }
    let id = text(&input, "id").unwrap_or_default().to_owned();
    lock_key(db, &[HANDOVER_KIND, &id]).await?;
    let secret = text(&input, "token").and_then(link_of).filter(|(of, _)| *of == id).map(|(_, secret)| secret);
    match answer(db, &id, true, secret).await?.as_str() {
        "accepted" => {}
        "no-link" => return Err(invalid("token", "Open the newest link in the email we sent you, and accept it there.").into()),
        "paused" => {
            let (business, from) = names_of(&ctx, &id).await?;
            return Err(paused(&business, &from));
        }
        said => {
            return match rows(db, &format!("SELECT {HANDOVER_COLUMNS} FROM handovers WHERE account_id = tenancy.account_id() AND to_account_id = account_id AND id = $1"), &[Param::from(id.as_str())]).await?.first().map(HandoverRow::of) {
                Some(row) if row.status == "accepted" || row.status == "moving" => Ok(kept(&ctx, Value::Object(row.out(&ctx.tenant)))),
                Some(row) if row.status == "cancelled" => Err(invalid("id", "This offer was withdrawn.").into()),
                _ if said == "gone" => Err(offer_gone()),
                _ => Err(not_found().into()),
            };
        }
    }
    let row = load_handover(db, &id, true).await?;
    let (business, from) = names_of(&ctx, &id).await?;
    match ctx.tools().call(WALLET_SETTLED, json!({ "subAccountId": row.client_id })).await? {
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool => return Err(error.into()),
        CallResult::Ok { data, .. } if data.get("settled") == Some(&Value::Bool(false)) => {
            return Err(invalid("id", format!("{business} can't move yet: {from} has to settle {business}'s Wallet balance first. Ask {from} to do that, then accept again. Nothing moved.")).into());
        }
        _ => {}
    }
    if let Some(name) = unconfirmed_mover(&ctx, &row).await? {
        return Err(invalid("id", format!("{name} hasn't confirmed their email address yet. Once they do, {business} can move.")).into());
    }
    let replaces = make_room(&ctx, db, &row.id, text(&input, "replaces")).await?;
    if let Err(SubAccountMoveError(why, code)) = move_sub_account(db, &row.client_id, None, "handovers.accept", &new_id()).await? {
        if code == "42501" && !why.contains(&row.client_id) {
            return Err(invalid("id", why).into());
        }
        eprintln!("{}", json!({ "level": "ERROR", "message": "A Sub-account could not move", "subAccountId": row.client_id, "handoverId": row.id, "reason": why }));
        return Err(invalid("id", format!("{business} can't move yet: something in it still belongs to {from}. Nothing moved. Try again in a minute; if it says this again, ask {from} to contact support.")).into());
    }
    let accepted = one(db, "SELECT handover_version::text AS v, app_ids AS apps FROM public.account_handover_accept($1)", &[Param::from(row.id.as_str())]).await?;
    let version = accepted.as_ref().and_then(|r| r.str("v")).filter(|v| !v.is_empty());
    let Some(version) = version else { return Err(offer_gone()) };
    log_handover(&ctx, &row, Some("accepted"), version.parse().unwrap_or(0));
    if replaces {
        take_place(db, &row.id).await?;
    }
    let apps: Vec<String> = accepted.map(|r| r.value("apps")).and_then(|a| a.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())).unwrap_or_default();
    uninstall_resold(&ctx, &row.client_id, &apps).await?;
    tell(&ctx, "handovers.accepted", &row, format!("{} accepted {business}", who_answers(db, &row).await?), "It moved to their Account.".to_owned(), None);
    Ok(Value::Object(row.with_status("accepted").out(&ctx.tenant)))
}

async fn accept_said(input: Value, ctx: Ctx) -> Result<Option<String>, Error> {
    let db = db_of(&ctx)?;
    let Some((business, from, _)) = said_of(db, &input).await? else { return Ok(None) };
    let take = format!("Take {business} from {from}");
    let Some(replaced) = text(&input, "replaces") else { return Ok(Some(take)) };
    let own = one(db, "SELECT name FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1 AND id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])", &[Param::from(replaced)]).await?;
    Ok(Some(format!("{take}. {} goes to the trash for {TRASH_DAYS} days.", own.map_or_else(|| "A business you can\u{2019}t see".to_owned(), |r| quote(&r.string("name"))))))
}

fn accept_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.accept",
        title: "Accept a Sub-account from another Account",
        description: "Accepts a handover offered to the caller's confirmed address or to their Account, as an Owner of the Account it goes to: the Sub-account moves whole into this Account in one job, beside what it has. token is the one in the link of the offer's email, which an offer to an address needs. Where the Plan has no room, replaces is the id of the business it takes the place of, as handovers.offered gives it: that one goes to the trash for 90 days, and is refused, naming what still runs, while clients.delete would stop at it: a subscription or running ads. It cannot be undone, only offered back. A paused Sub-account, or a Wallet balance not settled with the client, is refused.",
        input: z::object([("id", id()), ("token", link_token().optional()), ("replaces", id().optional())]),
        output: handover(),
        tables: vec!["handovers", "client_settings", "accounts"],
        action_class: ActionClass::Irreversible,
        sensitive: Some(Sensitivity { agents_only: true, ..Sensitivity::always(SensitiveKind::Permanent) }),
        undo: UndoRule::none("A handover is not undone: the Account that received the Sub-account can offer it back, which moves it again."),
        permission: permission("clients", RoleAction::View),
        includes: vec![BILLING_ROOM, WALLET_SETTLED, BOOKINGS_FREED, running_ads::RUNNING, "apps.list", "apps.uninstall"],
        examples: vec![json!({ "id": EXAMPLE_ID, "token": "token-from-the-email" })],
        sentence: Some(Arc::new(|input, ctx| Box::pin(accept_said(input, ctx)))),
        handler: handler(accept),
        ..defaults()
    })
}

async fn become_agency(ctx: &Ctx, db: &Db) -> Result<bool, Error> {
    let changed = one(db, "SELECT account_switch_to_agency() AS changed", &[]).await?.and_then(|r| r.bool("changed")) == Some(true);
    if changed {
        let mut event = BusinessEventInput::new("accounts.agency.switched", json_object(&json!({ "accountId": ctx.tenant.account_id })));
        event.sub_account = LinePlace::Account;
        ctx.activity.event(event);
    }
    Ok(changed)
}

async fn switch_to_agency(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    require_owner(db, &ctx.tenant, "switch it to an agency").await?;
    let answer = json!({ "kind": "agency" });
    Ok(if become_agency(&ctx, db).await? { answer } else { kept(&ctx, answer) })
}

fn switch_tool() -> Tool {
    account_tool(Tool {
        name: "accounts.agency.switch",
        title: "Switch the Account to an agency",
        description: "Makes a single business's own Account an agency's: it can then make more Sub-accounts for its clients, and the tools for agencies (Brands, Client plans, reselling, rebilling, handovers, making and sharing Snapshots) open to it. Only an Owner. An agency's Account stays one: it is not switched back.",
        input: z::object([]),
        output: z::object([("kind", z::literal("agency"))]),
        tables: vec!["accounts"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An agency's Account stays one; it is never switched back to a single business."),
        permission: permission("account", RoleAction::ManageSettings),
        owner: true,
        examples: vec![json!({})],
        handler: handler(switch_to_agency),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![close_tool(), reopen_tool(), state_tool(), close_final_tool(), start_tool(), get_tool(), list_tool(), offered_tool(), cancel_tool(), lock_set_tool(), lock_get_tool(), open_link_tool(), link_send_tool(), accept_tool(), switch_tool()]
}

pub fn register(module: Module) -> Module {
    module.keyed::<dyn RecordUndoTarget>(ACCOUNT_KIND, Arc::new(AccountUndo)).keyed::<dyn RecordUndoTarget>(HANDOVER_KIND, Arc::new(HandoverUndo))
}

pub fn provide(_platform: &Platform) {}

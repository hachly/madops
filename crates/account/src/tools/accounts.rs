// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::{SubAccountMoveError, database_now, move_sub_account, offer_sub_account_move, purge_closed_account, withdraw_sub_account_move};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, json_object, kept, lock_key, not_found, one, rows};
use madops_base::seams::engine::due_event;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use super::text;
use crate::plan_store::RUNNING_SUBSCRIPTION;
use crate::shapes::{account_state, account_tool, defaults, handover, id};
use crate::store::{
    ACCOUNT_KIND, BILLING_ROOM, ClientOrder, DAY_MS, LoadOptions, PURGE_DAYS, all_clients, is_owner, is_sub_account_owner, load, load_client, log_client, require_owner, require_room_for_sub_account,
    state_of, write_client,
};

pub const HANDOVER_KIND: &str = "handover";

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
                "SELECT a.name FROM accounts a JOIN account_state s ON s.account_id = a.id WHERE a.id = tenancy.account_id() AND a.closed_at IS NOT NULL AND s.purge_at <= now()",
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
    to_account_id: String,
    kind: String,
    status: String,
    preview: Value,
    version: i64,
    created_at: String,
}

impl HandoverRow {
    fn of(r: &Row) -> Self {
        Self {
            id: r.string("id"),
            client_id: r.string("client_id"),
            from_account_id: r.string("from_account_id"),
            to_account_id: r.string("to_account_id"),
            kind: r.string("kind"),
            status: r.string("status"),
            preview: r.value("preview"),
            version: r.i64("version").unwrap_or(0),
            created_at: r.ms("created_at").map(iso_ms).unwrap_or_default(),
        }
    }

    fn out(&self) -> Map<String, Value> {
        let mut o = Map::new();
        o.insert("id".into(), json!(self.id));
        o.insert("subAccountId".into(), json!(self.client_id));
        o.insert("fromAccountId".into(), json!(self.from_account_id));
        o.insert("toAccountId".into(), json!(self.to_account_id));
        o.insert("kind".into(), json!(self.kind));
        o.insert("status".into(), json!(self.status));
        o.insert("preview".into(), self.preview.clone());
        o.insert("createdAt".into(), json!(self.created_at));
        o
    }

    fn with_status(&self, status: &str) -> Self {
        Self { status: status.to_owned(), ..self.clone() }
    }
}

const HANDOVER_COLUMNS: &str = "id, client_id, from_account_id, to_account_id, kind, status, preview, version::text AS version, created_at";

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
    let state = |s: &str| json_object(&json!({ "subAccountId": h.client_id, "fromAccountId": h.from_account_id, "toAccountId": h.to_account_id, "kind": h.kind, "status": s }));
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

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let now = load_handover(db, id, true).await?;
        let wanted = if state.is_null() { "cancelled".to_owned() } else { state.get("status").and_then(Value::as_str).unwrap_or_default().to_owned() };
        if wanted != "cancelled" && now.kind == "request" && load_account(db, false).await?.line.handovers_locked {
            return Err(invalid("entryId", "This Account locked handovers, so a move is its to offer; the request cannot be opened again.").into());
        }
        let version = one(
            db,
            "SELECT public.account_handover_status($1, $2, $3)::text AS v",
            &[Param::from(id), Param::from(now.status.as_str()), Param::from(wanted.as_str())],
        )
        .await?
        .and_then(|r| r.str("v"))
        .filter(|v| !v.is_empty());
        let Some(version) = version else { return Err(invalid("entryId", "The handover changed since; it cannot be put back.").into()) };
        if wanted == "open" {
            refused(offer_sub_account_move(db, &now.client_id, &now.to_account_id).await?, "entryId")?;
        } else if now.status == "open" {
            refused(withdraw_sub_account_move(db, &now.client_id).await?, "entryId")?;
        }
        Ok(Restored { version: version.parse().unwrap_or(0), ..Restored::default() })
    }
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

const CLOSE_FINAL_TOOL: &str = "accounts.close.final";
const CLOSE_FINAL_EVENT: &str = "accounts.close-final";
const PURGE_BATCH: i64 = 5_000;
const PROMO_WRITE_OFF: &str = "wallet.promotional.write-off";
const WALLET_SETTLED: &str = "wallet.settled.get";

fn permission(module: &'static str, action: RoleAction) -> Permission {
    Permission { module, action }
}

fn forbidden_error(message: &str) -> Error {
    ToolError::new(ErrorCode::Forbidden, message).into()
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
    let handing = rows(db, "SELECT client_id FROM handovers WHERE account_id = tenancy.account_id() AND status IN ('open', 'moving')", &[]).await?;
    if !paying.is_empty() || !handing.is_empty() {
        let mut parts = Vec::new();
        if !paying.is_empty() {
            parts.push(format!("cancel the Client plan subscriptions of {}", paying.iter().map(|p| p.string("name")).collect::<Vec<_>>().join(", ")));
        }
        if !handing.is_empty() {
            parts.push(format!("finish or withdraw {} handover{}", handing.len(), if handing.len() > 1 { "s" } else { "" }));
        }
        return Err(invalid("confirmName", format!("Before closing, {}.", parts.join(" and "))).into());
    }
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
        description: "Closes the Account: every Sub-account pauses and its staff are signed out, and it is purged 30 days later unless reopened. Only an Owner, typing the Account's name. Money left in the Wallet is not refunded. Running Client plan subscriptions and unfinished handovers are refused until they end.",
        input: z::object([("confirmName", z::string())]),
        output: account_state().extend([("walletNotice", z::string())]),
        tables: vec!["account_state", "client_settings"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
        permission: permission("account", RoleAction::ManageSettings),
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
        Some(at) => one(db, "SELECT $1::timestamptz <= now() AS past", &[Param::from(at.as_str())]).await?.and_then(|r| r.bool("past")) == Some(true),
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

async fn close_final(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    load_account(db, true).await?;
    let is_final = one(db, &format!("SELECT (closed_at <= now() - interval '{PURGE_DAYS} days') AS final FROM accounts WHERE id = tenancy.account_id()"), &[]).await?.and_then(|r| r.bool("final"));
    if is_final != Some(true) {
        return Ok(kept(&ctx, json!({ "final": false, "purged": 0 })));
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
        description: "For the platform's timers only: 30 days after an Account closed, when it can no longer be reopened, its unspent promotional credit is written off (wallet.promotional.write-off) and all of its data is purged, in every module, stored files included, 5000 rows at a time; only the invoices, payments, the Wallet's ledger, consent and opt-out records the law requires stay, with its Owners' sign-in to read them. An Account reopened, or closed again later, is left alone.",
        input: due_event(),
        output: z::object([("final", z::boolean()), ("purged", z::number().int().nonnegative())]),
        tables: vec!["account_state", "records"],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: permission("account", RoleAction::ManageSettings),
        includes: vec![PROMO_WRITE_OFF],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": CLOSE_FINAL_EVENT, "recordKind": null, "recordId": null, "data": {}, "activityId": null, "occurredAt": "2027-01-04T09:00:00.000Z" })],
        handler: handler(close_final),
        ..defaults()
    })
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub_account_id = text(&input, "subAccountId").unwrap_or_default().to_owned();
    let to_account_id = text(&input, "toAccountId").unwrap_or_default().to_owned();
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
    if to_account_id == ctx.tenant.account_id {
        return Err(invalid("toAccountId", format!("{to_account_id} is this Account; name another Account.")).into());
    }
    let id = new_id();
    let made = one(
        db,
        "SELECT public.account_handover_open($1, $2, $3, $4, $5) AS ok",
        &[Param::from(id.as_str()), Param::from(client.id.as_str()), Param::from(to_account_id.as_str()), Param::from(kind), Param::from(stringify(&preview()))],
    )
    .await?;
    if made.and_then(|r| r.bool("ok")) != Some(true) {
        return Err(invalid("toAccountId", format!("There is no Account {to_account_id}.")).into());
    }
    refused(offer_sub_account_move(db, &client.id, &to_account_id).await?, "toAccountId")?;
    let row = load_handover(db, &id, false).await?;
    log_handover(&ctx, &row, None, 1);
    let owners: Vec<String> = if kind == "request" {
        rows(db, "SELECT user_id::text FROM account_user_roles WHERE account_id = tenancy.account_id() AND built_in = 'owner'", &[]).await?.iter().map(|r| r.string("user_id")).collect()
    } else {
        Vec::new()
    };
    let mut data = Map::new();
    data.insert("handoverId".into(), json!(id));
    data.insert("kind".into(), json!(kind));
    data.insert("toAccountId".into(), json!(to_account_id));
    if !owners.is_empty() {
        data.insert(
            "notify".into(),
            json!({
                "userIds": owners,
                "kind": "handover.requested",
                "title": format!("{} asks to move to another Account", client.name),
                "body": "Withdraw the request from the handover, or lock handovers to keep moves yours",
                "recordId": id,
                "recordKind": "handover",
            }),
        );
    }
    let mut event = BusinessEventInput::new("handovers.started", data);
    event.record_kind = Some(HANDOVER_KIND.to_owned());
    event.record_id = Some(id.clone());
    ctx.activity.event(event);
    Ok(Value::Object(row.out()))
}

fn start_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.start",
        for_agencies: true,
        title: "Offer a Sub-account to another Account",
        description: "The Account's Owner offers a Sub-account to another Account, or the Sub-account's own Owner asks to move it (unless the Account locked handovers). Both Accounts see the offer and a preview of what moves and what stays; nothing moves before the other Account's Owner accepts.",
        input: z::object([("subAccountId", id()), ("toAccountId", id())]),
        output: handover(),
        scope: ToolScope::Either,
        tables: vec!["handovers"],
        action_class: ActionClass::Reversible,
        sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
        permission: permission("clients", RoleAction::View),
        examples: vec![json!({ "subAccountId": EXAMPLE_ID, "toAccountId": EXAMPLE_ID })],
        handler: handler(start),
        ..defaults()
    })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    if !is_owner(db, &ctx.tenant).await? {
        return Err(not_found().into());
    }
    let row = load_handover(db, text(&input, "id").unwrap_or_default(), false).await?;
    if row.status == "cancelled" && row.to_account_id == ctx.tenant.account_id {
        return Err(not_found().into());
    }
    Ok(Value::Object(row.out()))
}

fn get_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.get",
        title: "Read a handover",
        description: "A handover and its preview of what moves and what stays. Either side's Owner reads it; nobody else. A withdrawn offer is gone for the receiving side.",
        input: z::object([("id", id())]),
        output: handover(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission("clients", RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..defaults()
    })
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    if !is_owner(db, &ctx.tenant).await? {
        return Err(forbidden_error("Only an Owner of either Account withdraws or declines a handover."));
    }
    let id = text(&input, "id").unwrap_or_default();
    lock_key(db, &[HANDOVER_KIND, id]).await?;
    let row = load_handover(db, id, true).await?;
    if row.status == "accepted" || row.status == "moving" {
        return Err(invalid("id", "This handover was already accepted.").into());
    }
    if row.status == "cancelled" {
        return Ok(kept(&ctx, Value::Object(row.out())));
    }
    let version = one(db, "SELECT public.account_handover_status($1, 'open', 'cancelled')::text AS v", &[Param::from(row.id.as_str())]).await?.and_then(|r| r.str("v")).filter(|v| !v.is_empty());
    let Some(version) = version else { return Err(invalid("id", "This handover is no longer open.").into()) };
    refused(withdraw_sub_account_move(db, &row.client_id).await?, "id")?;
    log_handover(&ctx, &row, Some("cancelled"), version.parse().unwrap_or(0));
    Ok(Value::Object(row.with_status("cancelled").out()))
}

fn cancel_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.cancel",
        title: "Withdraw a handover",
        description: "The offering side withdraws an open offer, or the receiving side declines it; nothing moves. Either side's Owner only.",
        input: z::object([("id", id())]),
        output: handover(),
        tables: vec!["handovers"],
        action_class: ActionClass::Reversible,
        permission: permission("clients", RoleAction::View),
        examples: vec![json!({ "id": EXAMPLE_ID })],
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
    if !is_owner(db, &ctx.tenant).await? {
        return Err(forbidden_error("Only an Owner of the Account reads its handovers."));
    }
    let found = rows(
        db,
        &format!(
            "SELECT {HANDOVER_COLUMNS} FROM handovers
          WHERE account_id = tenancy.account_id()
            AND ($1::text IS NULL OR status = $1)
            AND ($2::uuid IS NULL OR client_id = $2)
            AND NOT (status = 'cancelled' AND to_account_id = tenancy.account_id())
          ORDER BY created_at DESC, id DESC LIMIT 500"
        ),
        &[Param::from(text(&input, "status")), Param::from(text(&input, "subAccountId"))],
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
            let mut o = h.out();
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
        description: "The Account's handovers, newest first: offers it made and offers made to it, with what moves and what stays and the Sub-account's and both Accounts' names. Either side's Owner reads them; a withdrawn offer is gone for the receiving side. status narrows them, such as to the open ones.",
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

async fn accept(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    if !is_owner(db, &ctx.tenant).await? {
        return Err(forbidden_error("Only the receiving Account's Owner accepts a handover."));
    }
    let id = text(&input, "id").unwrap_or_default();
    lock_key(db, &[HANDOVER_KIND, id]).await?;
    let row = load_handover(db, id, true).await?;
    if row.to_account_id != ctx.tenant.account_id {
        return Err(not_found().into());
    }
    if row.status == "cancelled" {
        return Err(invalid("id", "This offer was withdrawn.").into());
    }
    if row.status != "open" {
        return Ok(kept(&ctx, Value::Object(row.out())));
    }
    match ctx.tools().call(WALLET_SETTLED, json!({ "subAccountId": row.client_id })).await? {
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool => return Err(error.into()),
        CallResult::Ok { data, .. } if data.get("settled") == Some(&Value::Bool(false)) => {
            return Err(invalid("id", "This Sub-account's Wallet holds a balance its Account has not settled with the client. Ask the Account that offered it to settle that balance first; nothing moved.").into());
        }
        _ => {}
    }
    require_room_for_sub_account(&ctx, "id").await?;
    refused(move_sub_account(db, &row.client_id, None, "handovers.accept", &new_id()).await?, "id")?;
    let accepted = one(db, "SELECT handover_version::text AS v, app_ids AS apps FROM public.account_handover_accept($1)", &[Param::from(row.id.as_str())]).await?;
    let version = accepted.as_ref().and_then(|r| r.str("v")).filter(|v| !v.is_empty());
    let Some(version) = version else { return Err(invalid("id", "This handover is no longer open.").into()) };
    log_handover(&ctx, &row, Some("accepted"), version.parse().unwrap_or(0));
    let apps: Vec<String> = accepted.map(|r| r.value("apps")).and_then(|a| a.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())).unwrap_or_default();
    uninstall_resold(&ctx, &row.client_id, &apps).await?;
    Ok(Value::Object(row.with_status("accepted").out()))
}

fn accept_tool() -> Tool {
    account_tool(Tool {
        name: "handovers.accept",
        title: "Accept a Sub-account from another Account",
        description: "The receiving Account's Owner accepts a handover, and the Sub-account moves whole in one job. It cannot be undone, only offered back. A Sub-account Wallet balance not settled with the client is refused.",
        input: z::object([("id", id())]),
        output: handover(),
        tables: vec!["handovers"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A handover is not undone: the Account that received the Sub-account can offer it back, which moves it again."),
        permission: permission("clients", RoleAction::View),
        includes: vec![BILLING_ROOM, WALLET_SETTLED, "apps.list", "apps.uninstall"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(accept),
        ..defaults()
    })
}

async fn switch_to_agency(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    require_owner(db, &ctx.tenant, "switch it to an agency").await?;
    let changed = one(db, "SELECT account_switch_to_agency() AS changed", &[]).await?.and_then(|r| r.bool("changed"));
    if changed != Some(true) {
        return Ok(kept(&ctx, json!({ "kind": "agency" })));
    }
    let mut event = BusinessEventInput::new("accounts.agency.switched", json_object(&json!({ "accountId": ctx.tenant.account_id })));
    event.sub_account = LinePlace::Account;
    ctx.activity.event(event);
    Ok(json!({ "kind": "agency" }))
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
    vec![close_tool(), reopen_tool(), state_tool(), close_final_tool(), start_tool(), get_tool(), list_tool(), cancel_tool(), lock_set_tool(), lock_get_tool(), accept_tool(), switch_tool()]
}

pub fn register(module: Module) -> Module {
    module.keyed::<dyn RecordUndoTarget>(ACCOUNT_KIND, Arc::new(AccountUndo)).keyed::<dyn RecordUndoTarget>(HANDOVER_KIND, Arc::new(HandoverUndo))
}

pub fn provide(_platform: &Platform) {}

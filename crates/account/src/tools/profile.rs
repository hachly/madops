// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::stringify;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, db_of, json_object, kept, not_found, one};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::visibility::RecordVisibility;
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use crate::shapes::{account_tool, business_address, contact_email, contact_phone, contact_website, country_code, defaults, id, plain_address, stored_address, with_whole_phone};
use crate::store::{require_account_scope, same};

pub const PROFILE_KIND: &str = "account-profile";

const FIELDS: [&str; 7] = ["name", "email", "phone", "website", "address", "country", "niche"];

fn profile() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("email", z::string().nullable()),
        ("phone", z::string().nullable()),
        ("website", z::string().nullable()),
        ("address", stored_address().nullable()),
        ("country", z::string().nullable()),
        ("niche", z::string().nullable()),
    ])
}

fn address_of(stored: &Value) -> Value {
    stored_address().parse(stored).map_or(Value::Null, |a| plain_address(&a))
}

async fn lock_profile(db: &Db) -> Result<(), Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('account_profile:' || tenancy.account_id()::text, 0))", &[]).await?;
    db.query("SELECT 1 FROM account_profile WHERE account_id = tenancy.account_id() FOR UPDATE", &[]).await?;
    Ok(())
}

async fn load_profile(db: &Db, lock: bool) -> Result<(Map<String, Value>, i64), Error> {
    if lock {
        lock_profile(db).await?;
    }
    let row = one(
        db,
        "SELECT a.name, p.email, p.phone, p.website, p.address, p.country, p.niche, p.version::text AS version
       FROM accounts a LEFT JOIN account_profile p ON p.account_id = a.id WHERE a.id = tenancy.account_id()",
        &[],
    )
    .await?;
    let Some(row) = row else { return Err(not_found().into()) };
    let mut state = Map::new();
    state.insert("name".into(), json!(row.string("name")));
    for key in ["email", "phone", "website"] {
        state.insert(key.into(), json!(row.str(key)));
    }
    state.insert("address".into(), address_of(&row.value("address")));
    state.insert("country".into(), json!(row.str("country")));
    state.insert("niche".into(), json!(row.str("niche")));
    Ok((state, row.i64("version").unwrap_or(0)))
}

fn field<'a>(s: &'a Map<String, Value>, key: &str) -> &'a Value {
    s.get(key).unwrap_or(&Value::Null)
}

fn text_param(s: &Map<String, Value>, key: &str) -> Param {
    Param::from(field(s, key).as_str().map(str::to_owned))
}

async fn write_profile(db: &Db, s: &Map<String, Value>) -> Result<i64, Error> {
    db.query("UPDATE accounts SET name = $1 WHERE id = tenancy.account_id() AND name IS DISTINCT FROM $1", &[text_param(s, "name")]).await?;
    let address = field(s, "address");
    let row = one(
        db,
        "INSERT INTO account_profile (account_id, email, phone, website, address, country, niche) VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, $6)
     ON CONFLICT (account_id) DO UPDATE SET email = EXCLUDED.email, phone = EXCLUDED.phone, website = EXCLUDED.website, address = EXCLUDED.address,
       country = EXCLUDED.country, niche = EXCLUDED.niche, version = account_profile.version + 1
     RETURNING version::text AS version",
        &[
            text_param(s, "email"),
            text_param(s, "phone"),
            text_param(s, "website"),
            Param::from((!address.is_null()).then(|| stringify(address))),
            text_param(s, "country"),
            text_param(s, "niche"),
        ],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

pub struct ProfileUndo;

#[async_trait]
impl RecordUndoTarget for ProfileUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("settings".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, _place: &Place, _id: &str) -> Result<Option<i64>, Error> {
        lock_profile(db).await?;
        let row = one(db, "SELECT version::text AS version FROM account_profile WHERE account_id = tenancy.account_id()", &[]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, _id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let (now, _) = load_profile(db, false).await?;
        let s = match state.as_object() {
            Some(s) if !state.is_null() => s.clone(),
            _ => {
                let mut cleared = now;
                for key in ["email", "phone", "website", "address", "country", "niche"] {
                    cleared.insert(key.into(), Value::Null);
                }
                cleared
            }
        };
        Ok(Restored { version: write_profile(db, &s).await?, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, _place: &Place, _id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let (state, _) = load_profile(db, false).await?;
        Ok(Some(format!("the Account is named {}", field(&state, "name").as_str().unwrap_or_default())))
    }
}

fn out(id: &str, s: &Map<String, Value>) -> Value {
    let mut o = Map::new();
    o.insert("id".into(), json!(id));
    for key in FIELDS {
        o.insert(key.into(), field(s, key).clone());
    }
    Value::Object(o)
}

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account_scope(&ctx, None)?;
    let (state, _) = load_profile(db_of(&ctx)?, false).await?;
    Ok(out(&ctx.tenant.account_id, &state))
}

fn get_tool() -> Tool {
    account_tool(Tool {
        name: "account.profile.get",
        title: "Read the Account's business details",
        description: "The Account's own business details: name, email, phone, website, address, country and niche (its kind of business).",
        input: z::object([]),
        output: profile(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "settings", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(get),
        ..defaults()
    })
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account_scope(&ctx, None)?;
    let db = db_of(&ctx)?;
    let (before, version_before) = load_profile(db, true).await?;
    let input = with_whole_phone(input, field(&before, "address").get("country").and_then(Value::as_str).or(field(&before, "country").as_str()))?;
    let mut next = Map::new();
    for key in FIELDS {
        let value = match input.get(key) {
            None => field(&before, key).clone(),
            Some(given) if key == "address" => plain_address(given),
            Some(given) => given.clone(),
        };
        next.insert(key.into(), value);
    }
    if same(&Value::Object(before.clone()), &Value::Object(next.clone())) {
        return Ok(kept(&ctx, out(&ctx.tenant.account_id, &before)));
    }
    let version = write_profile(db, &next).await?;
    let mut line = ChangeLine::new(PROFILE_KIND, ctx.tenant.account_id.as_str(), Some(json_object(&Value::Object(before))), Some(json_object(&Value::Object(next.clone()))), Some(version_before), version);
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
    Ok(out(&ctx.tenant.account_id, &next))
}

fn update_tool() -> Tool {
    account_tool(Tool {
        name: "account.profile.update",
        title: "Change the Account's business details",
        description: "Changes the Account's own name, email, phone, website, address, country or niche. Only the fields given change; null clears one (the name cannot be cleared).",
        input: z::object([
            ("name", z::string().trim().min(1).max(200).optional()),
            ("email", contact_email().nullable().optional()),
            ("phone", contact_phone().nullable().optional()),
            ("website", contact_website().nullable().optional()),
            ("address", business_address().nullable().optional()),
            ("country", country_code().nullable().optional()),
            ("niche", z::string().trim().min(1).max(200).nullable().optional()),
        ]),
        output: profile(),
        tables: vec!["accounts", "account_profile"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "settings", action: RoleAction::ManageSettings },
        examples: vec![
            json!({ "name": "Dunmore Digital", "phone": "+14155550123" }),
            json!({ "website": "https://dunmore.example", "niche": "Marketing agency" }),
            json!({ "address": null }),
        ],
        handler: handler(update),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![get_tool(), update_tool()]
}

pub fn register(module: Module) -> Module {
    module.keyed::<dyn RecordUndoTarget>(PROFILE_KIND, Arc::new(ProfileUndo))
}

pub fn provide(_platform: &Platform) {}

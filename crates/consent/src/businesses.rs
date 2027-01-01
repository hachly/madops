// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{Place, one, rows, text};
use madops_base::tool::RoleAction;
use madops_base::visibility::RecordVisibility;
use serde_json::{Value, json};

use crate::ledger::{append_copies, entries_to_carry};
use crate::scope::Scope;

pub const BUSINESS_KIND: &str = "sending-business";
pub const USE_KIND: &str = "sending-business-use";

#[derive(Clone, Debug, PartialEq)]
pub struct BusinessState {
    pub name: String,
    pub set_up: bool,
    pub company_number: Option<String>,
    pub tax_id: Option<String>,
    pub country: Option<String>,
    pub postal_address: Option<Value>,
}

impl BusinessState {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "setUp": self.set_up,
            "companyNumber": self.company_number,
            "taxId": self.tax_id,
            "country": self.country,
            "postalAddress": self.postal_address,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Business {
    pub id: String,
    pub home_sub_account_id: String,
    pub state: BusinessState,
    pub version: i64,
    pub stored: bool,
}

const COLUMNS: &str = "id, home_sub_account_id, name, set_up, company_number, tax_id, country, postal_address, version";

fn from_row(row: &Row) -> Business {
    let postal = row.value("postal_address");
    Business {
        id: row.string("id"),
        home_sub_account_id: row.string("home_sub_account_id"),
        state: BusinessState {
            name: row.string("name"),
            set_up: row.bool("set_up").unwrap_or(false),
            company_number: row.str("company_number"),
            tax_id: row.str("tax_id"),
            country: row.str("country"),
            postal_address: (!postal.is_null()).then_some(postal),
        },
        version: row.i64("version").unwrap_or(0),
        stored: true,
    }
}

pub async fn find_business(db: &Db, account_id: &str, id: &str, lock: bool) -> Result<Option<Business>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM sending_businesses WHERE account_id = $1 AND id = $2 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, &[text(account_id), text(id)]).await?.as_ref().map(from_row))
}

pub async fn business_id_of(db: &Db, account_id: &str, sub_account_id: &str) -> Result<String, Error> {
    let found = one(db, "SELECT sending_business_id FROM sending_business_uses WHERE sub_account_id = $1 AND account_id = $2", &[text(sub_account_id), text(account_id)]).await?;
    Ok(found.and_then(|r| r.str("sending_business_id")).unwrap_or_else(|| sub_account_id.to_owned()))
}

async fn sub_account_name(db: &Db, account_id: &str, sub_account_id: &str) -> Result<Option<String>, Error> {
    Ok(one(db, "SELECT name FROM sub_accounts WHERE id = $1 AND account_id = $2", &[text(sub_account_id), text(account_id)]).await?.and_then(|r| r.str("name")))
}

pub async fn business_of(db: &Db, account_id: &str, sub_account_id: &str) -> Result<Business, Error> {
    let id = business_id_of(db, account_id, sub_account_id).await?;
    if let Some(stored) = find_business(db, account_id, &id, false).await? {
        return Ok(stored);
    }
    let name = sub_account_name(db, account_id, sub_account_id).await?.unwrap_or_else(|| "Sending business".to_owned());
    Ok(draft(&id, &name))
}

pub fn draft(sub_account_id: &str, name: &str) -> Business {
    Business {
        id: sub_account_id.to_owned(),
        home_sub_account_id: sub_account_id.to_owned(),
        state: BusinessState { name: name.to_owned(), set_up: false, company_number: None, tax_id: None, country: None, postal_address: None },
        version: 1,
        stored: false,
    }
}

pub async fn ensure_business(db: &Db, id: &str) -> Result<bool, Error> {
    Ok(one(db, "SELECT consent_draft_business($1) AS ok", &[text(id)]).await?.and_then(|r| r.bool("ok")) == Some(true))
}

pub async fn stored_business_of(db: &Db, account_id: &str, sub_account_id: &str) -> Result<Business, Error> {
    let id = business_id_of(db, account_id, sub_account_id).await?;
    ensure_business(db, &id).await?;
    find_business(db, account_id, &id, true).await?.ok_or_else(|| Error::other(format!("the Sending business {id} could not be made")))
}

pub async fn write_business(db: &Db, account_id: &str, id: &str, state: &BusinessState) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE sending_businesses SET name = $3, set_up = $4, company_number = $5, tax_id = $6, country = $7, postal_address = $8, version = version + 1
     WHERE account_id = $1 AND id = $2 RETURNING version",
        &[
            text(account_id),
            text(id),
            text(&state.name),
            Param::from(state.set_up),
            Param::from(state.company_number.as_deref()),
            Param::from(state.tax_id.as_deref()),
            Param::from(state.country.as_deref()),
            state.postal_address.as_ref().map_or(Param::Null, Param::json),
        ],
    )
    .await?;
    row.and_then(|r| r.i64("version")).ok_or_else(|| Error::other(format!("no Sending business {id}")))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Users {
    pub sub_account_ids: Vec<String>,
    pub trashed_sub_account_ids: Vec<String>,
}

pub async fn users_of(db: &Db, scope: &Scope) -> Result<IndexMap<String, Users>, Error> {
    let sql = format!(
        "SELECT s.id, coalesce(u.sending_business_id, s.id) AS business, NOT tenancy.sub_account_live(s.account_id, s.id) AS trashed FROM sub_accounts s
     LEFT JOIN sending_business_uses u ON u.sub_account_id = s.id AND u.account_id = s.account_id
     WHERE s.account_id = $1 {} ORDER BY s.created_at, s.id",
        if scope.sub_account_id.is_some() { "AND s.id = $2" } else { "" }
    );
    let params = match &scope.sub_account_id {
        Some(sub) => vec![text(&scope.account_id), text(sub)],
        None => vec![text(&scope.account_id)],
    };
    let mut out: IndexMap<String, Users> = IndexMap::new();
    for s in rows(db, &sql, &params).await? {
        let users = out.entry(s.string("business")).or_default();
        users.sub_account_ids.push(s.string("id"));
        if s.bool("trashed") == Some(true) {
            users.trashed_sub_account_ids.push(s.string("id"));
        }
    }
    Ok(out)
}

pub fn business_out(b: &Business, users: &Users) -> Value {
    json!({
        "id": b.id,
        "name": b.state.name,
        "setUp": b.state.set_up,
        "companyNumber": b.state.company_number,
        "taxId": b.state.tax_id,
        "country": b.state.country,
        "postalAddress": b.state.postal_address,
        "subAccountIds": users.sub_account_ids,
        "trashedSubAccountIds": users.trashed_sub_account_ids,
        "version": b.version,
    })
}

fn opt_string(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string()),
    }
}

fn as_state(value: &Value) -> Option<BusinessState> {
    let s = value.as_object()?;
    let name = s.get("name")?.as_str()?.to_owned();
    let set_up = s.get("setUp")?.as_bool()?;
    Some(BusinessState {
        name,
        set_up,
        company_number: opt_string(s.get("companyNumber")),
        tax_id: opt_string(s.get("taxId")),
        country: opt_string(s.get("country")),
        postal_address: s.get("postalAddress").filter(|v| !v.is_null()).cloned(),
    })
}

pub struct BusinessUndo;

#[async_trait]
impl RecordUndoTarget for BusinessUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("conversations".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        Ok(find_business(db, &place.account_id, id, true).await?.map(|b| b.version))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let before = as_state(state).ok_or_else(|| Error::other("a Sending business line always holds what it was"))?;
        Ok(Restored { version: write_business(db, &place.account_id, id, &before).await?, ..Restored::default() })
    }

    async fn describe(&self, db: &Db, place: &Place, id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        Ok(Some(match find_business(db, &place.account_id, id, false).await? {
            Some(b) => format!("it is now \"{}\"{}", b.state.name, if b.state.set_up { "" } else { " (a draft)" }),
            None => String::new(),
        }))
    }
}

pub struct UseUndo;

#[async_trait]
impl RecordUndoTarget for UseUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("conversations".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, sub_account_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM sending_business_uses WHERE sub_account_id = $1 AND account_id = $2 FOR UPDATE", &[text(sub_account_id), text(&place.account_id)]).await?;
        Ok(Some(row.and_then(|r| r.i64("version")).unwrap_or(0)))
    }

    async fn restore(&self, db: &Db, place: &Place, sub_account_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let business_id = state.get("sendingBusinessId").and_then(Value::as_str).unwrap_or(sub_account_id).to_owned();
        ensure_business(db, &business_id).await?;
        Ok(Restored { version: switch_use(db, &place.account_id, sub_account_id, &business_id).await?, ..Restored::default() })
    }
}

pub async fn switch_use(db: &Db, account_id: &str, sub_account_id: &str, business_id: &str) -> Result<i64, Error> {
    let from_id = business_id_of(db, account_id, sub_account_id).await?;
    let carried = if from_id == business_id { Vec::new() } else { entries_to_carry(db, account_id, sub_account_id, &from_id, business_id).await? };
    let version = set_use(db, account_id, sub_account_id, business_id).await?;
    append_copies(db, account_id, sub_account_id, business_id, &carried).await?;
    Ok(version)
}

async fn set_use(db: &Db, account_id: &str, sub_account_id: &str, business_id: &str) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO sending_business_uses (sub_account_id, account_id, sending_business_id) VALUES ($1, $2, $3)
     ON CONFLICT (sub_account_id, account_id) DO UPDATE SET sending_business_id = EXCLUDED.sending_business_id, version = sending_business_uses.version + 1
     RETURNING version",
        &[text(sub_account_id), text(account_id), text(business_id)],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

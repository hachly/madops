// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::kit::uuidv7;
use madops_base::record::{ACCOUNT_PLAN_LIMIT, Place, RecordUndoTarget, Restored, UndoItem, db_of, invalid, json_object, one, require_account_plan_feature, row_snapshot, rows};
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::store::{DOMAIN_KIND, domain_out};

#[derive(Clone, Debug)]
pub struct DomainRow {
    pub id: String,
    pub brand_id: String,
    pub host: String,
    pub purpose: String,
    pub status: String,
    pub token: String,
    pub certificate: String,
    pub removed: bool,
    pub version: i64,
}

impl DomainRow {
    pub fn of(r: &Row) -> Self {
        Self {
            id: r.string("id"),
            brand_id: r.string("brand_id"),
            host: r.string("host"),
            purpose: r.string("purpose"),
            status: r.string("status"),
            token: r.string("token"),
            certificate: r.string("certificate"),
            removed: !r.value("removed_at").is_null(),
            version: r.i64("version").unwrap_or(0),
        }
    }

    pub fn state(&self) -> DomainState {
        DomainState {
            brand_id: self.brand_id.clone(),
            host: self.host.clone(),
            purpose: self.purpose.clone(),
            status: self.status.clone(),
            token: self.token.clone(),
            certificate: self.certificate.clone(),
            removed: self.removed,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DomainState {
    pub brand_id: String,
    pub host: String,
    pub purpose: String,
    pub status: String,
    pub token: String,
    pub certificate: String,
    pub removed: bool,
}

impl DomainState {
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("brandId".into(), json!(self.brand_id));
        out.insert("host".into(), json!(self.host));
        out.insert("purpose".into(), json!(self.purpose));
        out.insert("status".into(), json!(self.status));
        out.insert("token".into(), json!(self.token));
        out.insert("certificate".into(), json!(self.certificate));
        out.insert("removed".into(), json!(self.removed));
        Value::Object(out)
    }

    fn from_value(state: &Value) -> Self {
        let text = |key: &str| state.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        Self {
            brand_id: text("brandId"),
            host: text("host"),
            purpose: text("purpose"),
            status: text("status"),
            token: text("token"),
            certificate: text("certificate"),
            removed: state.get("removed").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    pub fn out(&self, edge_target: Option<&str>) -> Value {
        domain_out(&self.brand_id, &self.host, &self.purpose, &self.status, &self.token, &self.certificate, edge_target)
    }
}

const COLUMNS: &str = "id, brand_id, host, purpose, status, token, certificate, removed_at, version::text AS version";

pub fn taken(host: &str) -> String {
    format!("{host} is already taken by a Brand; a domain can belong to one Brand only.")
}

pub async fn read_domain(db: &Db, host: &str) -> Result<Option<DomainRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM brand_domains WHERE account_id = tenancy.account_id() AND host = $1 AND removed_at IS NULL");
    Ok(one(db, &sql, &[Param::from(host)]).await?.as_ref().map(DomainRow::of))
}

pub async fn live_domain(db: &Db, host: &str) -> Result<Option<DomainRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM brand_domains WHERE account_id = tenancy.account_id() AND host = $1 AND removed_at IS NULL FOR UPDATE");
    Ok(one(db, &sql, &[Param::from(host)]).await?.as_ref().map(DomainRow::of))
}

pub async fn live_domains_of(db: &Db, brand_id: &str) -> Result<Vec<DomainRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM brand_domains WHERE account_id = tenancy.account_id() AND brand_id = $1 AND removed_at IS NULL ORDER BY created_at, id FOR UPDATE");
    Ok(rows(db, &sql, &[Param::from(brand_id)]).await?.iter().map(DomainRow::of).collect())
}

async fn require_free(db: &Db, host: &str, path: &str) -> Result<(), Error> {
    let held = one(db, "SELECT public.brand_host_proven_elsewhere($1) AS held", &[Param::from(host)]).await?;
    if held.and_then(|r| r.bool("held")) == Some(true) {
        return Err(invalid(path, taken(host)).into());
    }
    Ok(())
}

async fn holding<T, F, Fut>(db: &Db, path: &str, message: &str, write: F) -> Result<T, Error>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, Error>>,
{
    db.execute("SAVEPOINT brand_domain_hold", &[]).await?;
    match write().await {
        Ok(out) => {
            db.execute("RELEASE SAVEPOINT brand_domain_hold", &[]).await?;
            Ok(out)
        }
        Err(error) => {
            db.execute("ROLLBACK TO SAVEPOINT brand_domain_hold", &[]).await?;
            if error.pg_code() == Some("23505") {
                return Err(invalid(path, message).into());
            }
            Err(error)
        }
    }
}

pub async fn write_domain(db: &Db, id: &str, s: &DomainState, path: &str) -> Result<i64, Error> {
    if !s.removed && s.status == "verified" {
        require_free(db, &s.host, path).await?;
    }
    let row = holding(db, path, &taken(&s.host), || async {
        one(
            db,
            "UPDATE brand_domains SET status = $2, certificate = $3, removed_at = CASE WHEN $4 THEN coalesce(removed_at, now()) ELSE NULL END, version = version + 1
        WHERE account_id = tenancy.account_id() AND id = $1 RETURNING version::text AS version",
            &[Param::from(id), Param::from(s.status.as_str()), Param::from(s.certificate.as_str()), Param::from(s.removed)],
        )
        .await
    })
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

pub fn log_domain(ctx: &Ctx, id: &str, before: Option<(&DomainState, i64)>, after: (&DomainState, i64)) {
    ctx.activity.change(ChangeLine::new(
        DOMAIN_KIND,
        id,
        before.map(|(state, _)| row_snapshot("public.brand_domains", &json_object(&state.to_value()))),
        Some(row_snapshot("public.brand_domains", &json_object(&after.0.to_value()))),
        before.map(|(_, version)| version),
        after.1,
    ));
}

fn verify_token() -> String {
    let mut bytes = [0u8; 18];
    rand::fill(&mut bytes[..]);
    format!("brand-verify={}", URL_SAFE_NO_PAD.encode(bytes))
}

pub async fn hold_domain(ctx: &Ctx, db: &Db, brand_id: &str, host: &str, purpose: &str, path: &str) -> Result<DomainState, Error> {
    require_free(db, host, path).await?;
    let id = uuidv7();
    let token = verify_token();
    let made = holding(db, path, &taken(host), || async {
        Ok(db
            .execute(
                "INSERT INTO brand_domains (account_id, id, brand_id, host, purpose, token, status) VALUES (tenancy.account_id(), $1, $2, $3, $4, $5, 'pending')
       ON CONFLICT (account_id, host) WHERE removed_at IS NULL DO NOTHING",
                &[Param::from(id.as_str()), Param::from(brand_id), Param::from(host), Param::from(purpose), Param::from(token.as_str())],
            )
            .await?)
    })
    .await?;
    if made == 0 {
        return Err(invalid(path, taken(host)).into());
    }
    let state = DomainState {
        brand_id: brand_id.to_owned(),
        host: host.to_owned(),
        purpose: purpose.to_owned(),
        status: "pending".to_owned(),
        token,
        certificate: "none".to_owned(),
        removed: false,
    };
    log_domain(ctx, &id, None, (&state, 1));
    Ok(state)
}

pub async fn drop_domain(ctx: &Ctx, db: &Db, domain: &DomainRow) -> Result<DomainState, Error> {
    let before = domain.state();
    let next = DomainState { removed: true, ..before.clone() };
    let version = write_domain(db, &domain.id, &next, "host").await?;
    log_domain(ctx, &domain.id, Some((&before, domain.version)), (&next, version));
    let mut data = Map::new();
    data.insert("domainId".into(), json!(domain.id));
    data.insert("brandId".into(), json!(before.brand_id));
    data.insert("host".into(), json!(before.host));
    ctx.activity.event(BusinessEventInput::new("brands.domain.removed", data));
    Ok(before)
}

pub async fn drop_domains_of(ctx: &Ctx, db: &Db, brand_id: &str) -> Result<(), Error> {
    for domain in live_domains_of(db, brand_id).await? {
        drop_domain(ctx, db, &domain).await?;
    }
    Ok(())
}

pub struct DomainUndo;

#[async_trait]
impl RecordUndoTarget for DomainUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("brands".to_owned(), RoleAction::ManageSettings))
    }

    fn includes(&self) -> Vec<String> {
        vec![ACCOUNT_PLAN_LIMIT.to_owned()]
    }

    async fn after_undo(&self, ctx: &Ctx, _place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let ids: Vec<String> = items
            .iter()
            .filter(|i| i.was.as_ref().and_then(|w| w.get("removed")) != Some(&Value::Bool(false)))
            .map(|i| i.record_id.clone())
            .collect();
        if !ids.is_empty()
            && one(db_of(ctx)?, "SELECT 1 FROM brand_domains WHERE account_id = tenancy.account_id() AND id = ANY($1::uuid[]) AND removed_at IS NULL", &[Param::array(&ids)]).await?.is_some()
        {
            require_account_plan_feature(ctx, "brand-domains", "entryId").await?;
        }
        Ok(())
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM brand_domains WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let gone = DomainState {
                brand_id: String::new(),
                host: String::new(),
                purpose: "app".to_owned(),
                status: "pending".to_owned(),
                token: String::new(),
                certificate: "none".to_owned(),
                removed: true,
            };
            return Ok(Restored { version: write_domain(db, id, &gone, "entryId").await?, ..Restored::default() });
        }
        Ok(Restored { version: write_domain(db, id, &DomainState::from_value(state), "entryId").await?, ..Restored::default() })
    }
}

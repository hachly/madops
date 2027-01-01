// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::collate::locale_compare;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::identity::zitadel::{PortalPlace, ZitadelMemberPasswords};
use madops_base::json::iso_ms;
use madops_base::record::{Place, db_of, not_found, place_of};
use madops_base::reservations::Reservations;
use madops_base::seams::code_runtime::code_runtime;
use serde_json::{Map, Value, json};

use crate::access::{Caller, caller_of};
use crate::store::{BackendRow, RowRecord, count_rows, load_backend, project_of};

pub const RUN_ITEM: &str = "code.run";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasswordPlace {
    pub account_id: String,
    pub organization_id: String,
}

#[async_trait]
pub trait AppUserPasswords: Send + Sync {
    async fn set_password(&self, at: &PasswordPlace, email: &str, password: &str) -> Result<String, Error>;
    async fn check_password(&self, at: &PasswordPlace, email: &str, password: &str) -> Result<Option<String>, Error>;
    async fn end_sessions(&self, account_id: &str, subject: &str) -> Result<(), Error>;
}

struct ZitadelPasswords(Arc<ZitadelMemberPasswords>);

fn portal_place(at: &PasswordPlace) -> PortalPlace {
    PortalPlace { account_id: at.account_id.clone(), portal_id: at.organization_id.clone(), brand_id: String::new() }
}

#[async_trait]
impl AppUserPasswords for ZitadelPasswords {
    async fn set_password(&self, at: &PasswordPlace, email: &str, password: &str) -> Result<String, Error> {
        Ok(self.0.set_password(&portal_place(at), email, password).await?)
    }

    async fn check_password(&self, at: &PasswordPlace, email: &str, password: &str) -> Result<Option<String>, Error> {
        Ok(self.0.check_password(&portal_place(at), email, password).await?.map(|session| session.user_id))
    }

    async fn end_sessions(&self, account_id: &str, subject: &str) -> Result<(), Error> {
        Ok(self.0.end_sessions(account_id, subject).await?)
    }
}

#[cfg(feature = "harness")]
mod bridged {
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base::error::Error;
    use madops_base::harness::HarnessBridge;
    use madops_base::seams::networks::bridge::call;
    use serde_json::{Value, json};

    use super::{AppUserPasswords, PasswordPlace};

    pub struct BridgedPasswords(pub Arc<dyn HarnessBridge>);

    fn place_json(at: &PasswordPlace) -> Value {
        json!({ "accountId": at.account_id, "organizationId": at.organization_id })
    }

    impl BridgedPasswords {
        async fn ask(&self, method: &str, args: Vec<Value>) -> Result<Value, Error> {
            call(self.0.as_ref(), &format!("fakes/app-backends/passwords/{method}"), args).await.map_err(|thrown| Error::other(thrown.message))
        }
    }

    #[async_trait]
    impl AppUserPasswords for BridgedPasswords {
        async fn set_password(&self, at: &PasswordPlace, email: &str, password: &str) -> Result<String, Error> {
            let answer = self.ask("setPassword", vec![place_json(at), json!(email), json!(password)]).await?;
            answer.get("subject").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| Error::other("setPassword: the harness answered no subject"))
        }

        async fn check_password(&self, at: &PasswordPlace, email: &str, password: &str) -> Result<Option<String>, Error> {
            let answer = self.ask("checkPassword", vec![place_json(at), json!(email), json!(password)]).await?;
            Ok(answer.as_str().map(str::to_owned))
        }

        async fn end_sessions(&self, account_id: &str, subject: &str) -> Result<(), Error> {
            self.ask("endSessions", vec![json!({ "accountId": account_id }), json!(subject)]).await.map(|_| ())
        }
    }
}

pub fn passwords() -> Option<Arc<dyn AppUserPasswords>> {
    let platform = crate::platform()?;
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        return Some(Arc::new(bridged::BridgedPasswords(bridge)));
    }
    platform.seams.find::<ZitadelMemberPasswords>().map(|p| Arc::new(ZitadelPasswords(p)) as Arc<dyn AppUserPasswords>)
}

pub fn max_metered_ms() -> i64 {
    crate::platform().and_then(|p| code_runtime(&p.seams)).map_or(0, |runtime| runtime.max_metered_ms(None))
}

pub fn guide_price() -> Option<madops_base::tool::GuidePrice> {
    crate::platform()?.seams.find::<dyn Reservations>().and_then(|r| r.guide_price())
}

pub fn run_cost(metered_ms: f64) -> i64 {
    match guide_price() {
        None => 0,
        Some(price) => price(RUN_ITEM, metered_ms).unwrap_or(0),
    }
}

pub fn iso_now(ctx: &Ctx) -> String {
    iso_ms(ctx.now())
}

pub struct Opened<'a> {
    pub db: &'a Db,
    pub place: Place,
    pub now: String,
    pub backend: BackendRow,
    pub caller: Caller,
}

pub async fn open_backend<'a>(ctx: &'a Ctx, project_id: &str, lock: bool) -> Result<Opened<'a>, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = iso_now(ctx);
    if project_of(db, &place, project_id, &now).await?.is_none() {
        return Err(not_found().into());
    }
    let Some(backend) = load_backend(db, &place, project_id, lock).await? else { return Err(not_found().into()) };
    let caller = caller_of(ctx, db, &place, &backend, &now).await?;
    Ok(Opened { db, place, now, backend, caller })
}

fn copy_out(copy: Option<&Value>) -> Value {
    match copy {
        None | Some(Value::Null) => Value::Null,
        Some(copy) => json!({
            "version": copy.get("version").cloned().unwrap_or(Value::Null),
            "hosts": copy.get("hosts").cloned().unwrap_or(Value::Null),
            "deployedAt": copy.get("deployedAt").cloned().unwrap_or(Value::Null),
            "source": copy.get("source").cloned().unwrap_or(Value::Null),
        }),
    }
}

pub async fn backend_out(db: &Db, place: &Place, project_id: &str, row: Option<&BackendRow>) -> Result<Value, Error> {
    let counts = match row {
        Some(_) => count_rows(db, place, project_id).await?,
        None => Default::default(),
    };
    let tables: Vec<Value> = row
        .map(BackendRow::table_defs)
        .unwrap_or_default()
        .iter()
        .map(|t| json!({ "name": t.name, "fields": t.fields_json(), "access": t.access, "rows": counts.get(&t.name).copied().unwrap_or(0) }))
        .collect();
    let empty = Map::new();
    let functions = row.and_then(|r| r.functions.as_object()).unwrap_or(&empty);
    let mut named: Vec<(&String, &Value)> = functions.iter().collect();
    named.sort_by(|(a, _), (b, _)| locale_compare(a, b));
    let functions: Vec<Value> = named.into_iter().map(|(name, f)| json!({ "name": name, "preview": copy_out(f.get("preview")), "live": copy_out(f.get("live")) })).collect();
    Ok(json!({
        "projectId": project_id,
        "appId": row.map(|r| r.app_id.clone()),
        "portalId": row.map(|r| r.portal_id.clone()),
        "linkToContacts": row.is_some_and(|r| r.link_to_contacts),
        "tables": tables,
        "functions": functions,
    }))
}

pub fn row_out(row: &RowRecord) -> Value {
    json!({ "id": row.id, "table": row.table_name, "values": row.data, "ownerId": row.owner_id, "createdAt": row.created_at })
}

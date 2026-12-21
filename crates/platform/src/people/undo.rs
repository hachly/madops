// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::state::{Restored, UndoItem};
use madops_base::record::{Place, RecordUndoTarget, forbidden, one};
use madops_base::roles::widening_reason;
use madops_base::shared::hidden_addresses::never_hidden;
use madops_base::tool::RoleAction;
use serde_json::Value;

use super::common::{INVITATION, as_caller, lock_name_version, lock_user_version, may_change_user, number_of, place_sub, role_ref_of, set_removed, usable_role, write_names, write_reach};
use super::preferences::PROFILE;
use crate::store::{FindOptions, find, object_undo_target};
use crate::util::role_here;

fn users_account() -> Option<(String, RoleAction)> {
    Some(("users".to_owned(), RoleAction::ManageSettings))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

struct RoleUndo;

#[async_trait]
impl RecordUndoTarget for RoleUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("roles".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, _place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT staff_role_lock($1) AS version", &[Param::from(record_id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let row = if state.is_null() {
            as_caller(one(db, "SELECT version FROM staff_role_put($1, NULL, NULL, NULL, NULL, true)", &[Param::from(record_id)]).await)?
        } else {
            let hidden: Vec<String> = strings(state.get("hiddenFields")).into_iter().filter(|key| never_hidden(key).is_none()).collect();
            as_caller(
                one(
                    db,
                    "SELECT version FROM staff_role_put($1, $2, $3::text[], $4, $5::text[], $6)",
                    &[
                        Param::from(record_id),
                        Param::from(state.get("name").and_then(Value::as_str)),
                        Param::array(&strings(state.get("rights"))),
                        Param::from(state.get("onlyAssigned").and_then(Value::as_bool).unwrap_or(false)),
                        Param::array(&hidden),
                        Param::from(state.get("deletedAt").is_some_and(|at| !at.is_null())),
                    ],
                )
                .await,
            )?
        };
        Ok(Restored { version: number_of(row.as_ref(), "version"), ..Restored::default() })
    }
}

struct UserUndo;

#[async_trait]
impl RecordUndoTarget for UserUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        users_account()
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        lock_user_version(db, &place.account_id, record_id).await
    }

    async fn restore(&self, db: &Db, _place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let removed = state.get("status").and_then(Value::as_str) == Some("removed");
        Ok(Restored { version: set_removed(db, record_id, removed).await?.1, ..Restored::default() })
    }
}

struct UserRoleUndo;

#[async_trait]
impl RecordUndoTarget for UserRoleUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        users_account()
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        lock_user_version(db, &place.account_id, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let text = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        if state.is_null() || state.get("none") == Some(&Value::Bool(true)) {
            let given = state.get("subAccountId").filter(|v| !v.is_null());
            let place_where = match given {
                Some(_) => text("subAccountId"),
                None => place_sub(place),
            };
            if let Some(place_where) = place_where {
                as_caller(db.query("SELECT staff_assignment_set($1, $2, NULL, NULL, true)", &[Param::from(record_id), Param::from(place_where.as_str())]).await.map_err(Error::from))?;
            }
        } else {
            as_caller(
                db.query(
                    "SELECT staff_assignment_set($1, $2, $3, $4, false)",
                    &[Param::from(record_id), Param::from(text("subAccountId")), Param::from(text("builtIn")), Param::from(text("roleId"))],
                )
                .await
                .map_err(Error::from),
            )?;
        }
        Ok(Restored { version: lock_user_version(db, &place.account_id, record_id).await?.unwrap_or(0), ..Restored::default() })
    }
}

struct UserReachUndo;

#[async_trait]
impl RecordUndoTarget for UserReachUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        users_account()
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        lock_user_version(db, &place.account_id, record_id).await
    }

    async fn restore(&self, db: &Db, _place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let none = serde_json::json!({ "none": true });
        let reach = if state.is_null() { &none } else { state };
        Ok(Restored { version: write_reach(db, record_id, reach).await?, ..Restored::default() })
    }
}

struct UserNameUndo;

#[async_trait]
impl RecordUndoTarget for UserNameUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        users_account()
    }

    fn owner_of(&self, state: &Value) -> Option<Option<String>> {
        Some(state.get("userId").and_then(Value::as_str).map(str::to_owned))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        lock_name_version(db, &place.account_id, record_id).await
    }

    async fn may_undo(&self, ctx: &Ctx, _place: &Place, record_id: &str) -> Result<(), Error> {
        may_change_user(ctx, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            return Ok(Restored { version: lock_name_version(db, &place.account_id, record_id).await?.unwrap_or(0), ..Restored::default() });
        }
        let names = write_names(db, record_id, state.get("firstName").and_then(Value::as_str), state.get("lastName").and_then(Value::as_str)).await?;
        Ok(Restored { version: names.version, ..Restored::default() })
    }
}

struct Guarded {
    inner: Arc<dyn RecordUndoTarget>,
    profile: bool,
}

impl Guarded {
    async fn check_invitation(&self, place: &Place, state: &Value, ctx: Option<&Ctx>) -> Result<(), Error> {
        let waiting = state.get("status").and_then(Value::as_str) == Some("waiting");
        let deleted = state.get("deletedAt").is_some_and(truthy);
        let Some(role) = state.get("role").filter(|r| truthy(r)) else { return Ok(()) };
        if !waiting || deleted {
            return Ok(());
        }
        let Some(ctx) = ctx else { return Err(forbidden("Only whoever may invite with its Role can put this invitation back.", None).into()) };
        let mut there = ctx.clone();
        there.tenant.sub_account_id = place_sub(place);
        let manager = role_here(&there).await?;
        let wider = match manager {
            None => Some("you hold no Role here".to_owned()),
            Some(manager) => widening_reason(&usable_role(&there, &role_ref_of(role), "entryId").await?, &manager),
        };
        if let Some(wider) = wider {
            return Err(forbidden(format!("You cannot invite someone with a Role wider than your own: {wider}."), None).into());
        }
        Ok(())
    }

    async fn check_profile(&self, db: &Db, record_id: &str, state: &Value, ctx: Option<&Ctx>) -> Result<(), Error> {
        let user_id = match state.get("userId") {
            None | Some(Value::Null) => find(db, PROFILE, record_id, FindOptions { deleted: true, ..FindOptions::default() }).await?.and_then(|found| found.user_id),
            Some(given) => given.as_str().map(str::to_owned),
        };
        let Some(user_id) = user_id.filter(|u| !u.is_empty()) else { return Ok(()) };
        let Some(ctx) = ctx else { return Err(forbidden("Only whoever may change this User's profile can put it back.", None).into()) };
        may_change_user(ctx, &user_id).await
    }
}

#[async_trait]
impl RecordUndoTarget for Guarded {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.inner.lock_version(db, place, record_id).await
    }

    fn account(&self) -> Option<(String, RoleAction)> {
        self.inner.account()
    }

    fn owner_of(&self, state: &Value) -> Option<Option<String>> {
        self.inner.owner_of(state)
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        self.inner.after_undo(ctx, place, items).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if self.profile {
            self.check_profile(db, record_id, state, ctx).await?;
        } else {
            self.check_invitation(place, state, ctx).await?;
        }
        self.inner.restore(db, place, record_id, state, was, ctx).await
    }
}

pub fn people_undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![
        ("platform.invitation", Arc::new(Guarded { inner: object_undo_target(INVITATION), profile: false })),
        ("platform.role", Arc::new(RoleUndo)),
        ("platform.user", Arc::new(UserUndo)),
        ("platform.user-role", Arc::new(UserRoleUndo)),
        ("platform.user-reach", Arc::new(UserReachUndo)),
        ("platform.user-name", Arc::new(UserNameUndo)),
        ("platform.user-profile", Arc::new(Guarded { inner: object_undo_target(PROFILE), profile: true })),
    ]
}

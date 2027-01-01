// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::record::{Place, RecordUndoTarget, Restored, changed, json_object, one, text};
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::engine::custom_id;

pub type State = Map<String, Value>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SubAccount {
    Required,
    Optional,
    None,
}

pub struct ObjectSpec {
    pub kind: &'static str,
    pub table: &'static str,
    pub sub_account: SubAccount,
    pub columns: &'static [(&'static str, &'static str, bool)],
    pub trash: bool,
    pub put: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct Stored {
    pub id: String,
    pub sub_account_id: Option<String>,
    pub account_id: String,
    pub version: i64,
    pub created_at: Option<String>,
    pub state: State,
}

fn keys(spec: &ObjectSpec) -> Vec<(&'static str, &'static str, bool)> {
    let mut out: Vec<(&'static str, &'static str, bool)> = spec.columns.to_vec();
    if spec.trash {
        out.push(("deletedAt", "deleted_at", false));
    }
    out
}

fn to_row(spec: &ObjectSpec, state: &State) -> Vec<Param> {
    keys(spec)
        .iter()
        .map(|(key, _, json)| match state.get(*key) {
            None | Some(Value::Null) => Param::Null,
            Some(value) if *json => Param::Text(stringify(value)),
            Some(value) => Param::from_value(value),
        })
        .collect()
}

const NET_SALES_TITLES: [(&str, &str); 2] = [("Payments collected", "Net sales"), ("Payments collected over time", "Net sales over time")];

fn as_saved(mut saved: Value) -> Value {
    for item in saved.as_array_mut().into_iter().flatten() {
        let title = NET_SALES_TITLES.iter().find(|(old, _)| item["title"] == *old).map(|(_, title)| *title);
        let figure = if item["widget"].is_object() { &mut item["widget"] } else { &mut *item };
        let metric = figure["metric"].as_str().unwrap_or("").to_owned();
        if figure.get("dateBy").is_none() && (metric.starts_with("calendars.") || custom_id(&metric).is_some()) {
            figure["dateBy"] = json!("booked");
        }
        if let (Some(title), "payments.collected") = (title, metric.as_str()) {
            figure["metric"] = json!("payments.net");
            item["title"] = json!(title);
        }
    }
    saved
}

fn from_row(spec: &ObjectSpec, row: &madops_base::db::Row) -> State {
    let mut state = State::new();
    for (key, col, _) in keys(spec) {
        let value = row.value(col);
        state.insert(key.to_owned(), if ["widgets", "sections"].contains(&col) { as_saved(value) } else { value });
    }
    state
}

fn stored_of(spec: &ObjectSpec, row: &madops_base::db::Row, id: String, account_id: &str) -> Stored {
    Stored {
        id,
        sub_account_id: row.str("sub_account_id"),
        account_id: account_id.to_owned(),
        version: row.str("version_text").map_or(0, |v| madops_base::shared::js::number(&v) as i64),
        created_at: row.str("created_at"),
        state: from_row(spec, row),
    }
}

fn sub_column(spec: &ObjectSpec) -> &'static str {
    if spec.sub_account == SubAccount::None { "NULL::uuid AS sub_account_id" } else { "sub_account_id" }
}

pub async fn load(db: &Db, spec: &ObjectSpec, account_id: &str, id: &str, lock: bool) -> Result<Option<Stored>, Error> {
    let sql = format!(
        "SELECT *, {}, version::text AS version_text FROM {} WHERE account_id = $1 AND id = $2 {}",
        sub_column(spec),
        spec.table,
        if lock { "FOR UPDATE" } else { "" }
    );
    let row = one(db, &sql, &[text(account_id), text(id)]).await?;
    Ok(row.map(|r| stored_of(spec, &r, id.to_owned(), account_id)))
}

pub async fn load_where(db: &Db, spec: &ObjectSpec, account_id: &str, where_: &str, params: Vec<Param>, order: Option<&str>) -> Result<Vec<Stored>, Error> {
    let sql = format!(
        "SELECT *, {}, version::text AS version_text FROM {} WHERE account_id = $1 AND ({where_}) ORDER BY {}",
        sub_column(spec),
        spec.table,
        order.unwrap_or("created_at DESC, id DESC")
    );
    let mut all = vec![text(account_id)];
    all.extend(params);
    let found = db.query(&sql, &all).await?;
    Ok(found.iter().map(|r| stored_of(spec, r, r.string("id"), account_id)).collect())
}

async fn put_through(db: &Db, put: &str, id: &str, state: &State) -> Result<(i64, Option<String>), Error> {
    let row = one(db, &format!("SELECT version::text AS version, created_at FROM public.{put}($1, $2::jsonb)"), &[text(id), Param::Text(stringify(&Value::Object(state.clone())))]).await?;
    let Some(row) = row else { return Err(Error::other(format!("{put} answered no row for {id}"))) };
    Ok((row.str("version").map_or(0, |v| madops_base::shared::js::number(&v) as i64), row.str("created_at")))
}

fn with_trash(spec: &ObjectSpec, state: &State) -> State {
    let mut out = State::new();
    if spec.trash {
        out.insert("deletedAt".into(), Value::Null);
    }
    for (k, v) in state {
        out.insert(k.clone(), v.clone());
    }
    out
}

pub async fn insert(db: &Db, spec: &ObjectSpec, account_id: &str, sub_account_id: Option<&str>, id: &str, state: &State) -> Result<Stored, Error> {
    if let Some(put) = spec.put {
        let (version, created_at) = put_through(db, put, id, state).await?;
        return Ok(Stored {
            id: id.to_owned(),
            sub_account_id: sub_account_id.map(str::to_owned),
            account_id: account_id.to_owned(),
            version,
            created_at,
            state: with_trash(spec, state),
        });
    }
    let ks = keys(spec);
    let mut all: Vec<&str> = if spec.sub_account == SubAccount::None { vec!["account_id", "id"] } else { vec!["account_id", "sub_account_id", "id"] };
    let mut params: Vec<Param> = if spec.sub_account == SubAccount::None {
        vec![text(account_id), text(id)]
    } else {
        vec![text(account_id), sub_account_id.map_or(Param::Null, text), text(id)]
    };
    all.extend(ks.iter().map(|(_, col, _)| *col));
    params.extend(to_row(spec, state));
    let marks: Vec<String> = (1..=all.len()).map(|i| format!("${i}")).collect();
    let row = one(db, &format!("INSERT INTO {} ({}) VALUES ({}) RETURNING created_at", spec.table, all.join(", "), marks.join(", ")), &params).await?;
    Ok(Stored {
        id: id.to_owned(),
        sub_account_id: sub_account_id.map(str::to_owned),
        account_id: account_id.to_owned(),
        version: 1,
        created_at: row.and_then(|r| r.str("created_at")),
        state: with_trash(spec, state),
    })
}

pub async fn save(db: &Db, spec: &ObjectSpec, account_id: &str, id: &str, state: &State) -> Result<i64, Error> {
    if let Some(put) = spec.put {
        return Ok(put_through(db, put, id, state).await?.0);
    }
    let sets: Vec<String> = keys(spec).iter().enumerate().map(|(i, (_, col, _))| format!("{col} = ${}", i + 3)).collect();
    let mut params = vec![text(account_id), text(id)];
    params.extend(to_row(spec, state));
    let row = one(
        db,
        &format!("UPDATE {} SET {}, version = version + 1 WHERE account_id = $1 AND id = $2 RETURNING version::text AS version", spec.table, sets.join(", ")),
        &params,
    )
    .await?;
    let Some(row) = row else { return Err(Error::other(format!("{} {id} vanished during the call", spec.table))) };
    Ok(row.str("version").map_or(0, |v| madops_base::shared::js::number(&v) as i64))
}

pub fn log_line(ctx: &Ctx, spec: &ObjectSpec, id: &str, before: Option<(&State, i64)>, after: (&State, i64), sub_account_id: Option<Option<&str>>) {
    let Some(sub) = sub_account_id else {
        let before_value = before.map(|(s, v)| (Value::Object(s.clone()), v));
        changed(ctx, spec.kind, id, before_value.as_ref().map(|(s, v)| (s, *v)), (&Value::Object(after.0.clone()), after.1));
        return;
    };
    let mut line = ChangeLine::new(spec.kind, id, before.map(|(s, _)| json_object(&Value::Object(s.clone()))), Some(json_object(&Value::Object(after.0.clone()))), before.map(|(_, v)| v), after.1);
    if let Some(sub) = sub {
        line.sub_account = LinePlace::SubAccount(sub.to_owned());
    }
    ctx.activity.change(line);
}

pub fn merged(state: &State, next: &State) -> State {
    let mut out = state.clone();
    for (k, v) in next {
        out.insert(k.clone(), v.clone());
    }
    out
}

pub async fn update(ctx: &Ctx, db: &Db, spec: &ObjectSpec, stored: &Stored, next: &State) -> Result<Option<i64>, Error> {
    let all = merged(&stored.state, next);
    if same_value(&Value::Object(all.clone()), &Value::Object(stored.state.clone())) {
        return Ok(None);
    }
    let version = save(db, spec, &stored.account_id, &stored.id, &all).await?;
    log_line(ctx, spec, &stored.id, Some((&stored.state, stored.version)), (&all, version), Some(stored.sub_account_id.as_deref()));
    Ok(Some(version))
}

pub struct UndoTarget {
    pub spec: &'static ObjectSpec,
    pub empty: Option<State>,
    pub account: Option<(&'static str, RoleAction)>,
}

#[async_trait]
impl RecordUndoTarget for UndoTarget {
    fn account(&self) -> Option<(String, RoleAction)> {
        self.account.map(|(m, a)| (m.to_owned(), a))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, &format!("SELECT version::text AS version FROM {} WHERE account_id = $1 AND id = $2 FOR UPDATE", self.spec.table), &[text(&place.account_id), text(record_id)]).await?;
        Ok(row.and_then(|r| r.str("version")).map(|v| madops_base::shared::js::number(&v) as i64))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(current) = load(db, self.spec, &place.account_id, record_id, true).await? else {
            return Err(Error::other(format!("{} {record_id} is gone", self.spec.table)));
        };
        let next = if state.is_null() {
            if self.spec.trash {
                let mut next = current.state.clone();
                let deleted = match current.state.get("deletedAt") {
                    None | Some(Value::Null) => Value::String(iso_ms(database_now(db).await?)),
                    Some(v) => v.clone(),
                };
                next.insert("deletedAt".into(), deleted);
                next
            } else {
                merged(&current.state, self.empty.as_ref().unwrap_or(&State::new()))
            }
        } else {
            merged(&current.state, &json_object(state))
        };
        Ok(Restored { version: save(db, self.spec, &place.account_id, record_id, &next).await?, ..Restored::default() })
    }
}

pub static METRIC: ObjectSpec = ObjectSpec {
    kind: "custom-metric",
    table: "report_metrics",
    sub_account: SubAccount::Required,
    trash: true,
    columns: &[
        ("name", "name", false),
        ("kind", "kind", false),
        ("over", "over", false),
        ("field", "field", false),
        ("filter", "filter", true),
        ("dateBy", "date_by", false),
        ("formula", "formula", true),
    ],
    put: None,
};

pub static DASHBOARD: ObjectSpec = ObjectSpec {
    kind: "dashboard",
    table: "report_dashboards",
    sub_account: SubAccount::Required,
    trash: true,
    columns: &[
        ("name", "name", false),
        ("ownerId", "owner_id", false),
        ("widgets", "widgets", true),
        ("shares", "shares", true),
        ("wholeSubAccount", "whole_sub_account", false),
        ("theme", "theme", true),
        ("embeds", "embeds", true),
        ("templateId", "template_id", false),
    ],
    put: None,
};

pub static PREFS: ObjectSpec = ObjectSpec {
    kind: "dashboard-preferences",
    table: "report_dashboard_prefs",
    sub_account: SubAccount::Required,
    trash: false,
    columns: &[("userId", "user_id", false), ("dashboardId", "dashboard_id", false), ("pinned", "pinned", true)],
    put: None,
};

pub static TEMPLATE: ObjectSpec = ObjectSpec {
    kind: "dashboard-template",
    table: "report_templates",
    sub_account: SubAccount::None,
    trash: true,
    columns: &[("name", "name", false), ("widgets", "widgets", true), ("customMetrics", "custom_metrics", true), ("createdBy", "created_by", false)],
    put: Some("reporting_template_put"),
};

pub static REPORT: ObjectSpec = ObjectSpec {
    kind: "report",
    table: "reports",
    sub_account: SubAccount::Optional,
    trash: true,
    columns: &[
        ("name", "name", false),
        ("ownerId", "owner_id", false),
        ("sections", "sections", true),
        ("period", "period", true),
        ("compare", "compare", false),
        ("shares", "shares", true),
    ],
    put: None,
};

pub static SCHEDULE: ObjectSpec = ObjectSpec {
    kind: "report-schedule",
    table: "report_schedules",
    sub_account: SubAccount::Optional,
    trash: true,
    columns: &[
        ("reportId", "report_id", false),
        ("rule", "rule", true),
        ("recipients", "recipients", true),
        ("clients", "clients", true),
        ("clientIds", "client_ids", true),
        ("status", "status", false),
        ("requesterId", "requester_id", false),
        ("unsubscribed", "unsubscribed", true),
        ("nextRunAt", "next_run_at", false),
        ("byAccount", "by_account", false),
        ("parentId", "parent_id", false),
        ("auto", "auto", false),
    ],
    put: None,
};

pub static SETTINGS: ObjectSpec = ObjectSpec {
    kind: "report-settings",
    table: "report_settings",
    sub_account: SubAccount::None,
    trash: false,
    columns: &[("autoCreate", "auto_create", false), ("requesterId", "requester_id", false)],
    put: None,
};

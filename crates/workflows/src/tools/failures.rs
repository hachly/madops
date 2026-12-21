// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::access::user_in_sub_account;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::util::{EXAMPLE_ID, acting_user, json_object};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::record::UNDO_TOOL;
use madops_base::z;
use serde_json::{Value, json};

use crate::enrollments::EnrollmentRow;
use crate::schemas::id;
use crate::store::{db_of, scope_of, workflow_or_404};
use crate::tools::common::{MODULE, workflow_tool};

pub const FAILURE_WATCH_KIND: &str = "workflow-failure-watch";
pub const ERROR_NOTIFICATIONS_KIND: &str = "workflow-error-notifications";
pub const FAILED_NOTIFICATION: &str = "workflow";

struct WatchRow {
    id: String,
    workflow_id: String,
    user_id: String,
    notify: bool,
    version: i64,
}

impl WatchRow {
    fn from_row(row: &Row) -> Self {
        WatchRow { id: row.string("id"), workflow_id: row.string("workflow_id"), user_id: row.string("user_id"), notify: row.bool("notify").unwrap_or(false), version: row.i64("version").unwrap_or(0) }
    }

    fn state(&self) -> Value {
        json!({ "workflowId": self.workflow_id, "userId": self.user_id, "notify": self.notify })
    }
}

pub struct FailureWatchUndo;

#[async_trait]
impl RecordUndoTarget for FailureWatchUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db.query("SELECT version FROM workflow_failure_watchers WHERE account_id = $1 AND id = $2 FOR UPDATE", params![&place.account_id, record_id]).await?;
        Ok(rows.first().and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let notify = if state.is_null() { false } else { state.get("notify").and_then(Value::as_bool).unwrap_or(false) };
        let rows = db
            .query("UPDATE workflow_failure_watchers SET notify = $3, version = version + 1 WHERE account_id = $1 AND id = $2 RETURNING version", params![&place.account_id, record_id, notify])
            .await?;
        Ok(Restored { version: rows.first().and_then(|r| r.i64("version")).unwrap_or(0), also_changed: None, put: None })
    }
}

#[derive(Clone)]
struct ErrorNotifications {
    enabled: bool,
    admins: bool,
    user_ids: Vec<String>,
}

impl ErrorNotifications {
    fn off() -> Self {
        ErrorNotifications { enabled: false, admins: true, user_ids: Vec::new() }
    }

    fn of(row: Option<&Row>) -> Self {
        match row {
            Some(row) => ErrorNotifications {
                enabled: row.bool("enabled").unwrap_or(false),
                admins: row.bool("admins").unwrap_or(false),
                user_ids: row.value("user_ids").as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default(),
            },
            None => Self::off(),
        }
    }

    fn to_json(&self) -> Value {
        json!({ "enabled": self.enabled, "admins": self.admins, "userIds": self.user_ids })
    }
}

fn error_notifications() -> z::Schema {
    z::object([("enabled", z::boolean()), ("admins", z::boolean()), ("userIds", z::array(id()))])
}

pub struct ErrorNotificationsUndo;

#[async_trait]
impl RecordUndoTarget for ErrorNotificationsUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db.query("SELECT version FROM workflow_error_notifications WHERE sub_account_id = $1 AND account_id = $2 FOR UPDATE", params![record_id, &place.account_id]).await?;
        Ok(rows.first().and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let s = if state.is_null() {
            ErrorNotifications::off()
        } else {
            ErrorNotifications {
                enabled: state.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                admins: state.get("admins").and_then(Value::as_bool).unwrap_or(false),
                user_ids: crate::js::strings(state.get("userIds")),
            }
        };
        let rows = db
            .query(
                "UPDATE workflow_error_notifications SET enabled = $3, admins = $4, user_ids = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 RETURNING version",
                &[Param::from(record_id), Param::from(&place.account_id), Param::from(s.enabled), Param::from(s.admins), Param::array(&s.user_ids)],
            )
            .await?;
        Ok(Restored { version: rows.first().and_then(|r| r.i64("version")).unwrap_or(0), also_changed: None, put: None })
    }
}

async fn errors_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let rows = db_of(&ctx)?
        .query("SELECT enabled, admins, user_ids, version FROM workflow_error_notifications WHERE sub_account_id = $1 AND account_id = $2", params![scope.sub_account_id.as_deref(), &scope.account_id])
        .await?;
    Ok(ErrorNotifications::of(rows.first()).to_json())
}

async fn errors_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let sub_account_id = scope.sub_account_id.clone().unwrap_or_default();
    let found = db
        .query("SELECT enabled, admins, user_ids, version FROM workflow_error_notifications WHERE sub_account_id = $1 AND account_id = $2 FOR UPDATE", params![&sub_account_id, &scope.account_id])
        .await?;
    let before = ErrorNotifications::of(found.first());
    let given = input.get("userIds").and_then(Value::as_array);
    let user_ids: Vec<String> = match given {
        None => before.user_ids.clone(),
        Some(list) => {
            let mut out: Vec<String> = Vec::new();
            for id in list.iter().filter_map(Value::as_str) {
                if !out.iter().any(|o| o == id) {
                    out.push(id.to_owned());
                }
            }
            out
        }
    };
    if given.is_some() {
        let place = Place::new(sub_account_id.clone(), scope.account_id.clone());
        for (n, id) in user_ids.iter().enumerate() {
            let user = user_in_sub_account(db, &place, id).await?;
            if !user.ok {
                return Err(ToolError::new(ErrorCode::InvalidInput, format!("{} does not work in this Sub-account, so they cannot be told of its workflows' errors.", user.name))
                    .with_fields(vec![FieldProblem::new(format!("userIds.{n}"), "Not a User of this Sub-account.")])
                    .into());
            }
        }
    }
    let after = ErrorNotifications {
        enabled: input.get("enabled").and_then(Value::as_bool).unwrap_or(before.enabled),
        admins: input.get("admins").and_then(Value::as_bool).unwrap_or(before.admins),
        user_ids,
    };
    let off = ErrorNotifications::off();
    if !found.is_empty() && after.enabled == before.enabled && after.admins == before.admins && after.user_ids.join(",") == before.user_ids.join(",") {
        return Ok(madops_base::context::kept(&ctx, before.to_json()));
    }
    if found.is_empty() && after.enabled == off.enabled && after.admins == off.admins && after.user_ids.is_empty() {
        return Ok(madops_base::context::kept(&ctx, before.to_json()));
    }
    let rows = db
        .query(
            "INSERT INTO workflow_error_notifications (sub_account_id, account_id, enabled, admins, user_ids) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (sub_account_id, account_id) DO UPDATE SET enabled = EXCLUDED.enabled, admins = EXCLUDED.admins, user_ids = EXCLUDED.user_ids, version = workflow_error_notifications.version + 1
         RETURNING enabled, admins, user_ids, version",
            &[Param::from(&sub_account_id), Param::from(&scope.account_id), Param::from(after.enabled), Param::from(after.admins), Param::array(&after.user_ids)],
        )
        .await?;
    let next_row = rows.first().ok_or_else(|| Error::other("workflow_error_notifications kept no row"))?;
    let next = ErrorNotifications::of(Some(next_row));
    let mut line = ChangeLine::new(
        ERROR_NOTIFICATIONS_KIND,
        sub_account_id.clone(),
        found.first().map(|_| json_object(&before.to_json())),
        Some(json_object(&next.to_json())),
        found.first().and_then(|r| r.i64("version")),
        next_row.i64("version").unwrap_or(0),
    );
    line.sub_account = LinePlace::of(Some(sub_account_id));
    ctx.activity.change(line);
    Ok(next.to_json())
}

async fn watch_set(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let user_id = acting_user(&ctx.tenant);
    let (Some(user_id), Some(sub)) = (user_id, scope.sub_account_id.clone()) else {
        return Err(ToolError::new(ErrorCode::InvalidInput, "Choose a workflow's failure Notifications in its Sub-account, as yourself.").into());
    };
    let notify = input.get("notify").and_then(Value::as_bool).unwrap_or(false);
    let workflow = workflow_or_404(db, &scope, input.get("id").and_then(Value::as_str).unwrap_or(""), false, false).await?;
    let found = db
        .query(
            "SELECT id, sub_account_id, workflow_id, user_id, notify, version FROM workflow_failure_watchers WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND user_id = $4 FOR UPDATE",
            params![&sub, &scope.account_id, &workflow.id, &user_id],
        )
        .await?;
    let old = found.first().map(WatchRow::from_row);
    if old.as_ref().is_some_and(|o| o.notify) == notify {
        return Ok(madops_base::context::kept(&ctx, json!({ "workflowId": workflow.id, "notify": notify })));
    }
    let rows = match &old {
        Some(old) => {
            db.query(
                "UPDATE workflow_failure_watchers SET notify = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING id, sub_account_id, workflow_id, user_id, notify, version",
                &[Param::from(&sub), Param::from(&scope.account_id), Param::from(&old.id), Param::from(None::<String>), Param::from(notify)],
            )
            .await?
        }
        None => {
            db.query(
                "INSERT INTO workflow_failure_watchers (sub_account_id, account_id, id, workflow_id, user_id, notify) VALUES ($1, $2, $3, $4, $6, $5) RETURNING id, sub_account_id, workflow_id, user_id, notify, version",
                &[Param::from(&sub), Param::from(&scope.account_id), Param::from(madops_base::ids::new_id()), Param::from(&workflow.id), Param::from(notify), Param::from(&user_id)],
            )
            .await?
        }
    };
    let next = WatchRow::from_row(rows.first().ok_or_else(|| Error::other("workflow_failure_watchers kept no row"))?);
    let mut line = ChangeLine::new(FAILURE_WATCH_KIND, next.id.clone(), old.as_ref().map(|o| json_object(&o.state())), Some(json_object(&next.state())), old.as_ref().map(|o| o.version), next.version);
    line.sub_account = LinePlace::of(Some(sub));
    ctx.activity.change(line);
    Ok(json!({ "workflowId": workflow.id, "notify": next.notify }))
}

pub fn tools() -> Vec<Tool> {
    let errors_get_tool = workflow_tool(Tool {
        name: "workflows.error-notifications.get",
        title: "Read the Sub-account's workflow error notifications",
        description: "Whether a failing workflow step is told to the Sub-account's people (enabled), to its Owners and Admins (admins) and to the Users named (userIds), once a day per step, beside each User's own choice per workflow. Off until switched on.",
        input: z::object([]),
        output: error_notifications(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(errors_get),
        ..Tool::default()
    });
    let errors_set_tool = workflow_tool(Tool {
        name: "workflows.error-notifications.set",
        title: "Change the Sub-account's workflow error notifications",
        description: "Switches the Sub-account's workflow error notifications on or off, and who they go to: its Owners and Admins (admins, on by default) and any Users who work here (userIds). Each is told once a day per failing step, as their own Notification settings for workflows say; a User's own choice per workflow (workflows.failure-notifications.set) still adds them.",
        input: z::object([("enabled", z::boolean().optional()), ("admins", z::boolean().optional()), ("userIds", z::array(id()).max(100).optional())]),
        output: error_notifications(),
        tables: vec!["workflow_error_notifications"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::by(UNDO_TOOL),
        permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
        examples: vec![json!({ "enabled": true }), json!({ "enabled": true, "admins": false, "userIds": [EXAMPLE_ID] })],
        handler: handler(errors_set),
        ..Tool::default()
    });
    let set_tool = workflow_tool(Tool {
        name: "workflows.failure-notifications.set",
        title: "Choose a Notification when a workflow's step fails",
        description: "Chooses, for you, whether you get a Notification when a step of this workflow fails: once a day per step, naming the workflow and the step. How it reaches you (in the app, by email, by push) follows your choice for workflow Notifications.",
        input: z::object([("id", id()), ("notify", z::boolean())]),
        output: z::object([("workflowId", id()), ("notify", z::boolean())]),
        tables: vec!["workflow_failure_watchers"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::User],
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID, "notify": true }), json!({ "id": EXAMPLE_ID, "notify": false })],
        handler: handler(watch_set),
        ..Tool::default()
    });
    vec![set_tool, errors_get_tool, errors_set_tool]
}

pub fn undo_targets() -> Vec<(&'static str, std::sync::Arc<dyn RecordUndoTarget>)> {
    vec![(FAILURE_WATCH_KIND, std::sync::Arc::new(FailureWatchUndo)), (ERROR_NOTIFICATIONS_KIND, std::sync::Arc::new(ErrorNotificationsUndo))]
}

pub async fn notice_failure(ctx: &Ctx, row: &EnrollmentRow, step: &Value, reason: Option<&str>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let rows = db
        .query(
            "WITH s AS (SELECT enabled, admins, user_ids FROM workflow_error_notifications WHERE sub_account_id = $1 AND account_id = $2 AND enabled)
     SELECT DISTINCT x.user_id FROM (
         SELECT w.user_id FROM workflow_failure_watchers w WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.workflow_id = $3 AND w.notify
         UNION SELECT r.user_id FROM sub_account_user_roles r, s WHERE s.admins AND r.sub_account_id = $1 AND r.account_id = $2 AND r.built_in IN ('owner', 'admin')
         UNION SELECT unnest(s.user_ids) FROM s) x
       JOIN users u ON u.account_id = $2 AND u.id = x.user_id AND u.deactivated_at IS NULL
        AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach ur WHERE ur.sub_account_id = $1 AND ur.account_id = u.account_id AND ur.user_id = u.id)
             OR EXISTS (SELECT 1 FROM sub_account_user_roles sr WHERE sr.sub_account_id = $1 AND sr.account_id = u.account_id AND sr.user_id = u.id))
     ORDER BY x.user_id",
            params![&row.sub_account_id, &row.account_id, &row.workflow_id],
        )
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let day: String = madops_base::json::iso_ms(ctx.now()).chars().take(10).collect();
    let step_id = step.get("id").and_then(Value::as_str).unwrap_or("");
    let added = db
        .execute(
            "INSERT INTO workflow_failure_notices (sub_account_id, account_id, workflow_id, step_id, day) VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
            params![&row.sub_account_id, &row.account_id, &row.workflow_id, step_id, day],
        )
        .await?;
    if added == 0 {
        return Ok(());
    }
    let name = row.workflow_name.clone().unwrap_or_else(|| "A workflow".to_owned());
    let step_name = step.get("name").and_then(Value::as_str).or_else(|| step.get("kind").and_then(Value::as_str)).unwrap_or("").to_owned();
    let body = reason.unwrap_or_default();
    let user_ids: Vec<String> = rows.iter().map(|r| r.string("user_id")).collect();
    ctx.activity.event(BusinessEventInput::new(
        "workflows.step.failed",
        json_object(&json!({
            "workflowId": row.workflow_id,
            "stepId": step_id,
            "notify": {
                "userIds": user_ids,
                "kind": FAILED_NOTIFICATION,
                "title": format!("{name}: the step \"{step_name}\" failed"),
                "body": body,
                "recordId": row.record_id,
            },
        })),
    ));
    Ok(())
}

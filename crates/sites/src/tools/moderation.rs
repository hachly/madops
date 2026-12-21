// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::deps::{deps, now_iso, site_url};
use crate::tools::consent_banner::visitor_entry;
use crate::visitors::site::{Where, where_is};
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::kit::{AttemptRule, define_attempt_limit};
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, db_of, not_found, one, place_of, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

async fn site(ctx: &Ctx, id: &Value) -> Result<Row, Error> {
    let all = deps(ctx)?;
    let id = Param::from_value(id);
    let mut rows = all.platform.database.system(move |db| async move {
        Ok(db.query("SELECT site_key, sub_account_id, account_id FROM sites_projects WHERE id = $1 AND purged_at IS NULL", &[id]).await?)
    }).await?;
    if rows.len() != 1 {
        return Err(not_found().into());
    }
    Ok(rows.remove(0))
}

async fn review(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let key = site(&ctx, &input["id"]).await?.string("site_key");
    let row = one(db_of(&ctx)?, "SELECT suspended FROM sites_suspensions WHERE site_key=$1", &[Param::from(key.as_str())]).await?;
    Ok(json!({"url": site_url(deps(&ctx)?.as_ref(), &key), "suspended":row.and_then(|r|r.bool("suspended")).unwrap_or(false)}))
}

async fn suspend(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let project = site(&ctx, &input["id"]).await?;
    let key = project.string("site_key");
    let db = db_of(&ctx)?;
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('sites-live:' || $1, 0))", &[Param::from(key.as_str())]).await?;
    let row = one(db, "SELECT suspended FROM sites_suspensions WHERE site_key=$1", &[Param::from(key.as_str())]).await?;
    let held = input["suspended"] == true;
    let result = json!({"suspended":held});
    if row.and_then(|r| r.bool("suspended")).unwrap_or(false) == held {
        return Ok(kept(&ctx, result));
    }
    db.query(
        "INSERT INTO sites_suspensions (sub_account_id, account_id, site_key, suspended, reason) VALUES ($1,$2,$3,$4,$5)
         ON CONFLICT (site_key) DO UPDATE SET suspended=excluded.suspended, reason=excluded.reason",
        &[Param::from(project.string("sub_account_id")), Param::from(project.string("account_id")), Param::from(key), Param::from(held), Param::from_value(&input["reason"])],
    )
    .await?;
    let data = json!({"projectId":input["id"],"reason":input["reason"]});
    ctx.activity.event(BusinessEventInput::new(if held { "sites.project.suspended" } else { "sites.project.resumed" }, data.as_object().cloned().unwrap_or_default()));
    Ok(result)
}

async fn abuse(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let found = where_is(db_of(&ctx)?, &place_of(&ctx.tenant)?, &all.sites_domain, &now_iso(&ctx), input["url"].as_str().unwrap_or(""), input["siteKey"].as_str()).await?;
    let Where::Site { project, .. } = found else {
        return Err(not_found().into());
    };
    if project.live.is_null() {
        return Err(not_found().into());
    }
    ctx.services.count_attempt("sites.abuse", &format!("{}:{}", project.id, ctx.now() / 3_600_000)).await?;
    let data = json!({"projectId":project.id, "operatorSite":{"address":site_url(&all,&project.site_key), "signals":project.live.get("signals").cloned().unwrap_or(json!([])), "publisher":project.live["publishedBy"], "reason":"Site abuse report", "report":input["reason"]}});
    ctx.activity.event(BusinessEventInput::new("sites.abuse.reported", data.as_object().cloned().unwrap_or_default()));
    Ok(json!({"reported":true}))
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "sites.projects.review",
            title: "Review a Site",
            description: "Operators only. Check the public address and suspension status of the Site named by a review Notification.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("url", z::string()), ("suspended", z::boolean())]),
            action_class: ActionClass::Read,
            scope: ToolScope::Account,
            principals: vec![PrincipalKind::Operator],
            operator_own: true,
            permission: Permission { module: "operations", action: RoleAction::View },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(review),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.projects.suspend",
            title: "Suspend or restore a Site",
            description: "Operators only. Stop all addresses and previews of a Site, or restore them with suspended false.",
            input: z::object([("id", ID.clone()), ("suspended", z::boolean()), ("reason", z::string().trim().min(1).max(500))]),
            output: z::object([("suspended", z::boolean())]),
            tables: vec!["sites_suspensions"],
            action_class: ActionClass::Irreversible,
            scope: ToolScope::Account,
            principals: vec![PrincipalKind::Operator],
            operator_own: true,
            undo: UndoRule::none("Only an Operator may change the suspension."),
            permission: Permission { module: "operations", action: RoleAction::Edit },
            examples: vec![json!({"id":EXAMPLE_ID,"suspended":true,"reason":"Abuse report"})],
            handler: handler(suspend),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.abuse.report",
            title: "Report abuse on a Site",
            description: "Tell the Operators about abuse on a live Site. Give its default URL, or its custom URL and siteKey.",
            input: z::object([("url", z::url().max(2000)), ("siteKey", z::string().max(40).optional()), ("reason", z::string().trim().min(1).max(500))]),
            output: z::object([("reported", z::boolean())]),
            tables: vec!["outbox_events"],
            action_class: ActionClass::Irreversible,
            principals: vec![PrincipalKind::Visitor],
            undo: UndoRule::none("An abuse report cannot be recalled."),
            visitor: Some(visitor_entry(false, false)),
            attempt_limits: vec![define_attempt_limit(
                "sites.abuse",
                "place",
                AttemptRule { slow_after: None, pause_after: 5, pause_ms: 3_600_000, quiet_ms: 3_600_000 },
                "refuse",
                "none",
                "This Site has already been reported.",
            )],
            permission: Permission { module: "sites", action: RoleAction::Create },
            examples: vec![json!({"url":"https://0190a1b2c3d4e5f6a7b8c9d0e1f2a3b4.web.madops.localhost/","reason":"Misleading sign-in page"})],
            handler: handler(abuse),
            ..Tool::default()
        }),
    ]
}

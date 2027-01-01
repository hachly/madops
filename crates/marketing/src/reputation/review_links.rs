// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::Platform;
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Database, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::kit::bare_token;
use madops_base::record::{Place, db_of, not_found, place_of, record_tool};
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Surface, Tool, UndoRule, handler};
use madops_base::user_agent::is_mail_scanner;
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::objects::{change_row, field, id_of, obj, row_of, text};
use crate::reputation::common::REQUEST;
use crate::reputation::requests::REVIEW_LINK_PATH;

pub const OPEN_TOOL: &str = "review-requests.open";
static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]{16,40}$").expect("a fixed pattern"));

fn plain(status: u16, text: &str) -> Answer {
    let mut reply = Reply::default();
    reply.header("content-type", "text/plain; charset=utf-8");
    reply.header("cache-control", "no-store");
    reply.header("x-content-type-options", "nosniff");
    reply.body(status, None, text.as_bytes().to_vec())
}

pub async fn review_link_answer(platform: Platform, request: Incoming) -> Answer {
    if request.method != "GET" && request.method != "HEAD" {
        return plain(405, "Method not allowed.");
    }
    let path = request.url.path();
    let slug = bare_token(path.strip_prefix(REVIEW_LINK_PATH).unwrap_or(""));
    if !SLUG.is_match(slug) {
        return plain(404, "No such review link.");
    }
    let found = async {
        let db = Database::borrow(&platform.database.migrator).await?;
        db.query(
            "SELECT sub_account_id::text, account_id::text, link_url FROM public.review_requests
          WHERE slug = $1 AND link_url IS NOT NULL AND collector_id IS NULL AND tenancy.sub_account_live(account_id, sub_account_id) LIMIT 2",
            &[Param::from(slug)],
        )
        .await
    }
    .await;
    let Ok(rows) = found else { return plain(500, "Internal Server Error") };
    let Some(found) = (rows.len() == 1).then(|| row_of(&rows[0])) else { return plain(404, "No such review link.") };
    let url = if request.method == "HEAD" || is_mail_scanner(&request.header("user-agent").unwrap_or_default()) {
        Some(text(field(&found, "link_url")))
    } else {
        let tenant = TenantContext::new(
            text(field(&found, "account_id")),
            Some(text(field(&found, "sub_account_id"))),
            Principal { kind: PrincipalKind::System, id: "marketing.review-link".into(), on_behalf_of: None },
            1,
        );
        let Ok(opened) = platform.runtime().run(OPEN_TOOL, json!({ "request": slug }), CallOptions::new(tenant, Surface::Workflow)).await.answered_or(&[ErrorCode::NotFound, ErrorCode::Forbidden]) else { return plain(500, "Internal Server Error") };
        opened.and_then(|data| data["url"].as_str().map(str::to_owned))
    };
    let Some(url) = url.filter(|u| u.starts_with("http://") || u.starts_with("https://")) else { return plain(404, "No such review link.") };
    let mut reply = Reply::default();
    reply.header("location", url);
    reply.header("cache-control", "no-store");
    reply.header("referrer-policy", "no-referrer");
    reply.empty(302)
}

async fn review_requests_open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place: Place = place_of(&ctx.tenant)?;
    let request = db
        .query(
            "SELECT * FROM review_requests WHERE sub_account_id = $1 AND account_id = $2 AND slug = $3 FOR UPDATE",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(text(&input["request"]))],
        )
        .await?
        .first()
        .map(row_of);
    let url = request.as_ref().and_then(|r| field(r, "link_url").as_str().map(str::to_owned));
    let (Some(request), Some(url)) = (request, url) else { return Err(not_found().into()) };
    if !field(&request, "collector_id").is_null() {
        return Err(not_found().into());
    }
    if !field(&request, "clicked_at").is_null() {
        return Ok(kept(&ctx, json!({ "url": url })));
    }
    let now = madops_base::json::iso_ms(ctx.now());
    let mut changes = obj(vec![("clicked_at", json!(now))]);
    if field(&request, "opened_at").is_null() {
        changes.insert("opened_at".into(), json!(now));
    }
    changes.insert("next_repeat_at".into(), Value::Null);
    change_row(&ctx, db, &place, &REQUEST, &request, &changes, false).await?;
    let mut event = BusinessEventInput::new("reputation.review-request.clicked", obj(vec![("requestId", json!(id_of(&request))), ("sourceId", Value::Null)]));
    event.record_kind = Some("contact".into());
    event.record_id = Some(madops_base::z::value_string(field(&request, "contact_id")));
    ctx.activity.event(event);
    Ok(json!({ "url": url }))
}

pub fn review_link_tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "review-requests.open",
            title: "Open a tracked review link",
            description: "For the platform's tracked review links only: a Contact opened their request's link, which goes to the custom review link. It records the click on the request (its reminders stop) and answers the address to send them on to.",
            input: z::object([("request", z::string().regex("^[a-z0-9]{16,40}$", None))]),
            output: z::object([("url", z::string())]),
            tables: vec!["review_requests"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A Contact's click stays recorded."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
            examples: vec![json!({ "request": "0123456789abcdef01234567" })],
            handler: handler(review_requests_open),
            ..Tool::default()
        }),
    ]
}

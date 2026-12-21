// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use crate::shapes::{account_tool, defaults};
use crate::tools::text;
use async_trait::async_trait;
use madops_base::Platform;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming, Reply, hosts::LiveHosts, routes::routes};
use madops_base::record::{db_of, forbidden, invalid, json_object, kept, not_found};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::url::Url;
use madops_base::z;
use serde_json::{Value, json};
use uuid::Uuid;

pub struct LinkHost(pub Platform);

#[async_trait]
impl LiveHosts for LinkHost {
    async fn live(&self, name: &str) -> Result<bool, Error> {
        let name = name.to_ascii_lowercase();
        if !valid_host(&name) {
            return Ok(false);
        }
        self.0.database.system(|db| async move {
            Ok(db.query_opt("SELECT 1 FROM partners.settings WHERE id AND data->>'mode' IN ('local','both')
                AND lower(split_part(data->>'linkHost',':',1))=$1", &[Param::from(name)]).await?.is_some())
        }).await
    }
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|s| {
            !s.is_empty()
                && s.len() <= 63
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && host
            .rsplit('.')
            .next()
            .is_some_and(|t| t.bytes().any(|b| b.is_ascii_alphabetic()))
}

fn valid_origin(origin: &str) -> bool {
    Url::parse(origin).is_ok_and(|u| {
        u.scheme() == "https"
            && u.domain().is_some_and(valid_host)
            && u.origin().ascii_serialization() == origin
    })
}

pub fn tools() -> Vec<Tool> {
    vec![endpoint(false), endpoint(true)]
}

fn endpoint(edit: bool) -> Tool {
    let pair = z::object([("id", z::uuid()), ("origin", z::string())]);
    account_tool(Tool {
        name: if edit { "accounts.partner-cloud.update" } else { "accounts.partner-cloud.get" },
        title: if edit { "Pair a partner link" } else { "Read partner link connections" },
        description: if edit {
            "Use this to request or disconnect a Cloud pairing as the agency Owner. An active partner Owner can approve or revoke sharing a public referral link. Supply the HTTPS origin for request and approve, and the pairing id for approve and revoke."
        } else {
            "Use this to check an agency's Cloud pairing and approved sites as its Owner. A pairing shares only a public referral link."
        },
        input: if edit {
            z::object([
                ("action", z::enumeration(&["request", "disconnect", "approve", "revoke"])),
                ("origin", z::string().max(300).optional()),
                ("id", z::uuid().optional()),
            ])
        } else {
            z::object([])
        },
        output: z::object([
            ("enabled", z::boolean()),
            ("eligible", z::boolean()),
            ("request", pair.clone().nullable()),
            ("approvals", z::array(pair)),
        ]),
        action_class: if edit { ActionClass::Irreversible } else { ActionClass::Read },
        principals: vec![PrincipalKind::User],
        permission: Permission { module: "billing", action: if edit { RoleAction::Edit } else { RoleAction::View } },
        owner: true,
        for_agencies: true,
        tables: if edit { vec!["partners.cloud_requests", "partners.cloud_approvals", "partners.history"] } else { vec![] },
        copy: CopyRule::not_applicable("Pairings belong to one agency and require its Owner's approval."),
        examples: if edit {
            vec![json!({"action":"request","origin":"https://app.example.org"}), json!({"action":"disconnect"})]
        } else {
            vec![json!({})]
        },
        handler: handler(move |input, ctx| pairing(input, ctx, edit)),
        ..defaults()
    })
}

async fn pairing(input: Value, ctx: Ctx, edit: bool) -> Result<Value, Error> {
    let action = text(&input, "action").unwrap_or("read");
    let origin = text(&input, "origin");
    if matches!(action, "request" | "approve") && !origin.is_some_and(valid_origin) {
        return Err(invalid("origin", "Use an HTTPS origin without a path.").into());
    }
    let mut answer = db_of(&ctx)?
        .query_opt(
            "SELECT partners.cloud_pair($1,$2,$3) AS result",
            &[
                Param::from(action),
                Param::from(origin),
                Param::from(text(&input, "id")),
            ],
        )
        .await
        .map_err(|e| match e.code() {
            Some("42501") => Error::from(forbidden(
                "Only an eligible Account Owner can manage partner connections.",
                None,
            )),
            Some("23505" | "P0001") => Error::from(invalid(
                "id",
                "This pairing code is unavailable. Request a new code and try again.",
            )),
            _ => e.into(),
        })?
        .ok_or_else(not_found)?
        .value("result");
    let change_id = answer.as_object_mut().and_then(|object| object.remove("changeId"));
    if edit {
        let id = change_id.ok_or_else(not_found)?;
        if id.is_null() {
            return Ok(kept(&ctx, answer));
        }
        let change_id = id.as_str().ok_or_else(not_found)?;
        let audit = json_object(&json!({"action":action,"changeId":change_id}));
        let mut line = ChangeLine::new(
            "partner-change",
            change_id.to_owned(),
            None,
            Some(audit.clone()),
            None,
            1,
        );
        line.sub_account = Place::Account;
        ctx.activity.change(line);
        ctx.activity.event(BusinessEventInput::new("accounts.partner-cloud.changed", audit));
    }
    Ok(answer)
}

// This endpoint returns a published campaign URL. A pairing never grants access to an Account.
async fn status(platform: Platform, req: Incoming) -> Result<Answer, Error> {
    let mut reply = Reply::default();
    reply.header("cache-control", "no-store");
    reply.header("vary", "Origin");
    let Some(origin) = req.header("origin").filter(|s| valid_origin(s)) else {
        return Ok(reply.empty(403));
    };
    let Some(id) = req
        .body
        .as_ref()
        .filter(|b| b.len() == 36)
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return Ok(reply.empty(400));
    };
    let args = [Param::from(id.to_string()), Param::from(origin.clone())];
    let row=platform.database.system(|db|async move{
        Ok(db.query_opt("SELECT lower(s.data->>'linkHost') AS host,p.code FROM partners.cloud_approvals a
            JOIN partners.partners p ON p.account_id=a.partner_id JOIN partners.settings s ON s.id
            JOIN partners.campaigns c ON c.partner_id=p.account_id AND c.slug=p.code AND NOT c.archived
            JOIN public.accounts b ON b.id=p.account_id AND b.closed_at IS NULL AND b.purged_at IS NULL
            WHERE a.id=$1 AND a.origin=$2 AND a.revoked_at IS NULL AND p.status='active'
            AND s.data->>'mode' IN ('local','both')",&args).await?)
    }).await?;
    let Some(row) = row else {
        return Ok(reply.empty(404));
    };
    let base = format!("https://{}", row.string("host"));
    if !valid_origin(&base) {
        return Ok(reply.empty(404));
    }
    reply.header("access-control-allow-origin", origin);
    Ok(reply.json(
        200,
        &json!({"url":format!("{base}/r/{}",row.string("code"))}),
    ))
}

pub fn web(platform: &Platform) -> axum::Router {
    let p = platform.clone();
    let apps = platform.clone();
    routes(platform)
        .on_dynamic_host(
            axum::http::Method::POST,
            "/partner/connection",
            Arc::new(move |host| {
                let apps = apps.clone();
                Box::pin(async move {
                    if apps.settings().is_ok_and(|settings| settings.app_hosts.iter().chain(&settings.signup_hosts).any(|h| h.eq_ignore_ascii_case(&host))) {
                        return true;
                    }
                    apps.database.system(|db| async move {
                        Ok(db.query_opt("SELECT 1 FROM identity.host_brand($1) WHERE kind='app'", &[Param::from(host)]).await?.is_some())
                    }).await.unwrap_or(false)
                })
            }),
            move |req| {
                let p = p.clone();
                async move {
                    status(p, req)
                        .await
                        .unwrap_or_else(|_| Reply::default().empty(500))
                }
            },
        )
        .done()
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::front::Answer;
use madops_base::record::access::may_do;
use madops_base::record::references::used_by;
use madops_base::record::{Place, db_of, place_of, rows};
use madops_base::shared::words::words;
use madops_base::tool::RoleAction;
use madops_base::z::{self, Schema};
use serde_json::json;

use crate::deps::{Deps, deps, site_url};
use crate::form_assets::FORM_CSS;
use crate::form_host::{esc, token_vars, tokens_of};
use crate::serve::{Headers, plain, respond, with};
use crate::store::ProjectRow;
use crate::visitors::site::page_language;

pub const ADS_USING: &str = "ads.usage.find";

pub fn anyway() -> Schema {
    z::boolean().optional().describe("Without it, a project that a running ad sends people to, or whose form a workflow uses, stays as it is and the refusal names them; true goes ahead all the same.")
}

pub async fn asked_in_use(ctx: &Ctx, projects: &[&ProjectRow], anyway: bool) -> Result<(), Error> {
    if anyway {
        return Ok(());
    }
    let all = deps(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sees_ads = may_do(ctx, &place, "marketing", RoleAction::View).await?;
    let sees_workflows = may_do(ctx, &place, "workflows", RoleAction::View).await?;
    let mut lines: Vec<String> = Vec::new();
    for row in projects {
        let hosts = rows(
            db_of(ctx)?,
            "SELECT host FROM sites_domains WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND purpose = 'site'",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(row.id.as_str())],
        )
        .await?;
        let mut addresses = vec![site_url(&all, &row.site_key)];
        addresses.extend(hosts.iter().map(|d| d.string("host")).flat_map(|host| [format!("https://{host}/"), format!("https://www.{host}/")]));
        addresses.extend(row.form_id.iter().map(|id| format!("{}{id}", all.form_base)));
        let ads = ctx.tools().call(ADS_USING, json!({ "addresses": addresses })).await?.into_result()?;
        let before = if projects.len() > 1 { format!("{}: ", row.name) } else { String::new() };
        for ad in ads["ads"].as_array().into_iter().flatten() {
            lines.push(match ad["name"].as_str().filter(|_| sees_ads) {
                Some(name) => format!("{before}the running ad “{name}” sends people here"),
                None => format!("{before}a running ad sends people here"),
            });
        }
        if let Some(form) = &row.form_id {
            lines.extend(used_by(ctx, "form", form, None).await?.iter().map(|one| match one["name"].as_str().filter(|_| sees_workflows) {
                Some(name) => format!("{before}the workflow “{name}” uses it"),
                None => format!("{before}a workflow uses it"),
            }));
        }
    }
    if lines.is_empty() {
        return Ok(());
    }
    let message = format!("Nothing was changed, because it is still in use: {}. Change that first, or pass anyway: true.", lines.join("; "));
    Err(ToolError::new(ErrorCode::InvalidInput, message).with_fields(lines.into_iter().map(|line| FieldProblem::new("anyway", line)).collect()).into())
}

#[derive(Clone, Copy)]
pub enum Gone {
    Site,
    Form,
}

pub async fn gone_page(deps: &Deps, by: Gone, key: &str, headers: &Headers, head: bool) -> Result<Answer, Error> {
    let which = match by {
        Gone::Site => "p.site_key = $1",
        Gone::Form => "p.id = (SELECT f.project_id FROM sites_forms f WHERE f.id = $1)",
    };
    let sql = format!(
        "SELECT s.name, p.sub_account_id, p.account_id, v.files->>'styles.json' AS styles, home.site_key AS home, home.host FROM sites_projects p
           JOIN public.sub_accounts s ON s.id = p.sub_account_id AND s.account_id = p.account_id AND s.deleted_at IS NULL
           LEFT JOIN sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = coalesce((p.live->>'version')::int, p.draft_version)
           LEFT JOIN LATERAL (SELECT h.site_key, (SELECT CASE WHEN d.root_mode = 'redirect-to-www' THEN 'www.' || d.host ELSE d.host END FROM sites_domains d
                 WHERE d.sub_account_id = h.sub_account_id AND d.account_id = h.account_id AND d.project_id = h.id AND d.status = 'verified' AND d.purpose = 'site' ORDER BY d.created_at LIMIT 1) AS host
               FROM sites_projects h WHERE h.sub_account_id = p.sub_account_id AND h.account_id = p.account_id AND h.live IS NOT NULL AND h.deleted_at IS NULL AND h.purged_at IS NULL
                 AND (h.id = p.id OR h.type = 'website') AND tenancy.sub_account_live(h.account_id, h.sub_account_id) AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = h.site_key AND m.suspended)
               ORDER BY h.id = p.id DESC, h.created_at LIMIT 1) home ON true
          WHERE {which} AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended)"
    );
    let key = Param::from(key);
    let found = deps
        .platform
        .database
        .system(move |db| async move {
            let Some(row) = db.query(&sql, &[key]).await?.into_iter().next() else { return Ok(None) };
            let language = page_language(&db, &Place::new(row.string("sub_account_id"), row.string("account_id")), None).await?;
            Ok(Some((row, language)))
        })
        .await?;
    let Some((row, language)) = found else { return Ok(plain(404, "Not found.", headers)) };
    let home = row.str("host").map(|host| format!("https://{host}/")).or_else(|| row.str("home").map(|key| site_url(deps, &key)));
    let link = home.map(|url| format!("<a class=\"ps-result-button\" href=\"{}\">{}</a>", esc(&url), esc(&words(language, "server.chat.redirectLink", &[])))).unwrap_or_default();
    let name = esc(&row.string("name"));
    let html = format!(
        "<!doctype html><html lang=\"{language}\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>{name}</title><style>{}{FORM_CSS}</style></head><body><main class=\"ps-page\"><div class=\"ps-card\"><h1 class=\"ps-title\">{name}</h1><div class=\"ps-closed\"><p>{}</p>{link}</div></div></main></body></html>",
        token_vars(&tokens_of(row.str("styles").as_deref())),
        esc(&words(language, "server.page.gone", &[]))
    );
    let reply = with(headers, &[("content-type", "text/html; charset=utf-8"), ("cache-control", "no-store"), ("x-robots-tag", "noindex")]);
    Ok(respond(404, &reply, (!head).then(|| html.into_bytes())))
}

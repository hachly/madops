// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::front::start::whatwg_url;
use madops_base::shared::{
    js::{slice, trim},
    url::safe_web_url,
};
use serde_json::{Value, json};

pub fn web_address(raw: &str) -> Option<String> {
    whatwg_url(&safe_web_url(raw)?).map(|u| u.href)
}

pub fn refuse(problems: Vec<FieldProblem>) -> Error {
    let message = problems
        .iter()
        .map(|p| p.message.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    ToolError::invalid(if message.is_empty() {
        "Not valid.".into()
    } else {
        message
    })
    .with_fields(problems)
    .into()
}

pub fn fallback(raw: &Value, problems: &mut Vec<FieldProblem>) -> Value {
    let Some(url) = raw.as_str().filter(|s| !trim(s).is_empty()) else {
        return Value::Null;
    };
    if let Some(target) = web_address(url) {
        return json!(target);
    }
    problems.push(FieldProblem::new(
        "fallbackUrl",
        format!(
            "\"{}\" cannot be a fallback page. Only http and https addresses are allowed.",
            slice(url, 0, Some(80))
        ),
    ));
    Value::Null
}

async fn read(ctx: &Ctx, tool: &str, input: Value) -> Result<Option<Value>, Error> {
    match ctx.tools().call(tool, input).await?.into_result() {
        Ok(data) => Ok(Some(data)),
        Err(e) if matches!(e.code, ErrorCode::NotFound | ErrorCode::Forbidden) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn url_target(url: &str, path: &str) -> Result<String, FieldProblem> {
    web_address(url).ok_or_else(|| FieldProblem::new(format!("{path}.url"),
        format!("\"{}\" cannot be a link's destination. Only http and https addresses and our own pages (a site page, a form, the review page) are allowed.",slice(url,0,Some(80)))))
}

pub async fn target(ctx: &Ctx, dest: &Value) -> Result<Result<String, FieldProblem>, Error> {
    let problem = |field: &str, message: &str| {
        Err(FieldProblem::new(format!("destination.{field}"), message))
    };
    if let Some(url) = dest["url"].as_str() {
        return Ok(url_target(url, "destination"));
    }
    if let Some(id) = dest.get("projectId") {
        let Some(project) = read(ctx, "sites.projects.get", json!({"id":id})).await? else {
            return Ok(problem("projectId", "No such site."));
        };
        let Some(live) = project["live"]["url"].as_str() else {
            return Ok(problem(
                "projectId",
                &format!(
                    "'{}' is not published yet; publish it first.",
                    project["name"].as_str().unwrap_or("undefined")
                ),
            ));
        };
        let base = live.strip_suffix('/').unwrap_or(live);
        let Some(page_id) = dest.get("pageId") else {
            return Ok(Ok(format!("{base}/")));
        };
        let path = project["pages"]
            .as_array()
            .and_then(|pages| pages.iter().find(|p| &p["id"] == page_id))
            .and_then(|p| p["path"].as_str());
        return Ok(match path {
            Some(path) if path.starts_with('/') => Ok(format!("{base}{path}")),
            Some(path) => Ok(format!("{base}/{path}")),
            None => problem("pageId", "No such page in that site."),
        });
    }
    if let Some(id) = dest.get("formId") {
        let Some(form) = read(ctx, "sites.forms.get", json!({"id":id})).await? else {
            return Ok(problem("formId", "No such form."));
        };
        return Ok(match form["url"].as_str() {
            Some(url) => Ok(url.into()),
            None => problem(
                "formId",
                &format!(
                    "The form '{}' is not published yet; publish it first.",
                    form["name"].as_str().unwrap_or("undefined")
                ),
            ),
        });
    }
    if dest.get("reviewPage").is_some() {
        return Ok(
            match read(ctx, "review-pages.get", json!({}))
                .await?
                .as_ref()
                .and_then(|p| p["url"].as_str())
            {
                Some(url) => Ok(url.into()),
                None => problem("reviewPage", "The review page is not set up yet."),
            },
        );
    }
    if dest.get("bookingPageId").is_some() {
        return Ok(problem(
            "bookingPageId",
            "A booking page can't be chosen here yet: give the booking page's address as url.",
        ));
    }
    Ok(problem(
        "cardUserId",
        "Business cards make their own links: turn the card on with links.cards.update.",
    ))
}

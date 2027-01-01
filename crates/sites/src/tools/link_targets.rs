// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode};
use madops_base::params;
use madops_base::record::{db_of, place_of, record_tool, rows, schemas::ID};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::deps::{deps, now_iso, site_url};
use crate::store::{MODULE, present};
use crate::tools::store::store_of;

const LOOKUPS: [&str; 4] = ["calendars.list", "memberships.offers.list", "payments.links.list", "payments.products.list"];
const MOST: usize = 1000;

async fn all(ctx: &Ctx, tool: &'static str, key: &str, mut asked: Value) -> Result<Vec<Value>, Error> {
    let mut found: Vec<Value> = Vec::new();
    loop {
        let options = NestedCallOptions { own_right: true, ..NestedCallOptions::default() };
        let page = match ctx.tools().call_with(tool, asked.clone(), options).await? {
            CallResult::Ok { data, .. } => data,
            CallResult::Err(e) if matches!(e.code, ErrorCode::Forbidden | ErrorCode::NotFound | ErrorCode::UnknownTool) => return Ok(found),
            CallResult::Err(e) => return Err(e.into()),
        };
        found.extend(list(&page, key).iter().cloned());
        match page["cursor"].as_str() {
            Some(cursor) if found.len() < MOST => asked["cursor"] = json!(cursor),
            _ => return Ok(found),
        }
    }
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map_or(&[], Vec::as_slice)
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn target(kind: &str, id: &str, name: &str, of: Option<&str>, url: Option<&str>) -> Value {
    json!({ "kind": kind, "id": id, "name": name, "of": of, "url": url })
}

async fn targets(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let projects = rows(
        db_of(&ctx)?,
        &format!(
            "SELECT p.id, p.type, p.name, p.site_key, p.settings, p.live IS NOT NULL AS live, f.id AS form_id, f.name AS form_name,
                    (b.files->'_site.json'->>'body')::jsonb->'pages' AS pages, (v.files->>'site.json')::jsonb->'pages' AS named
               FROM sites_projects p
               JOIN sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = p.draft_version
               LEFT JOIN sites_forms f ON f.sub_account_id = p.sub_account_id AND f.account_id = p.account_id AND f.project_id = p.id
               LEFT JOIN sites_builds b ON b.sub_account_id = p.sub_account_id AND b.account_id = p.account_id AND b.id = (p.live->>'buildId')::uuid
              WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.deleted_at IS NULL AND {} AND (p.live IS NOT NULL OR (f.open AND f.live IS NOT NULL))
              ORDER BY lower(coalesce(f.name, p.name)), p.id LIMIT {MOST}",
            present("$3::timestamptz")
        ),
        params![&place.sub_account_id, &place.account_id, &now_iso(&ctx)],
    )
    .await?;
    let mut out: Vec<Value> = Vec::new();
    let mut sold_at: HashMap<String, String> = HashMap::new();
    for row in &projects {
        let (id, type_, name) = (row.string("id"), row.string("type"), row.str("form_name").unwrap_or_else(|| row.string("name")));
        let site = site_url(&deps, &row.string("site_key"));
        let live = row.bool("live") == Some(true);
        match (type_.as_str(), row.str("form_id")) {
            (_, Some(form)) => out.push(target("form", &form, &name, None, Some(&if live { site } else { format!("{}{form}", deps.form_base) }))),
            ("webinar", None) => out.push(target("webinar", &id, &name, None, Some(&site))),
            (_, None) => {
                if type_ == "store" {
                    for product in store_of(&row.value("settings")).product_ids.iter().filter_map(Value::as_str) {
                        sold_at.entry(product.to_owned()).or_insert_with(|| format!("{site}products/{product}"));
                    }
                }
                let (pages, named) = (row.value("pages"), row.value("named"));
                let pages = pages.as_array().map_or(&[][..], Vec::as_slice);
                let named = named.as_array().map_or(&[][..], Vec::as_slice);
                for page in pages {
                    let path = text(page, "path");
                    let title = named.iter().find(|p| p["id"] == page["id"]).map_or_else(|| text(page, "title"), |p| text(p, "name"));
                    let url = format!("{site}{}", path.trim_start_matches('/'));
                    out.push(if pages.len() == 1 { target("page", text(page, "id"), &name, None, Some(&url)) } else { target("page", text(page, "id"), title, Some(&name), Some(&url)) });
                }
                if pages.is_empty() {
                    out.push(target("page", &id, &name, None, Some(&site)));
                }
            }
        }
    }
    for calendar in all(&ctx, "calendars.list", "calendars", json!({})).await?.iter().filter(|c| c["active"] == true && c["published"] == true) {
        if let Some(url) = calendar["link"].as_str().filter(|link| link.starts_with("https://")) {
            out.push(target("calendar", text(calendar, "id"), text(calendar, "name"), None, Some(url)));
        }
    }
    let links = all(&ctx, "payments.links.list", "links", json!({ "active": true, "limit": 200 })).await?;
    let link_of = |price: &Value| {
        links.iter().find(|link| match list(link, "items") {
            [item] => price.is_string() && item["priceId"] == *price && item["quantity"] == 1 && item["adjustable"].is_null(),
            _ => false,
        })
    };
    let mut told: Vec<&Value> = Vec::new();
    let mut plan_prices: Vec<Value> = Vec::new();
    for offer in &all(&ctx, "memberships.offers.list", "offers", json!({ "status": "published" })).await? {
        let plans: Vec<&Value> = list(offer, "plans").iter().filter(|p| p["status"] == "on-sale" && p["priceId"].is_string() && p["amount"]["amountMicros"].as_i64().unwrap_or(0) > 0).collect();
        for plan in &plans {
            let link = link_of(&plan["priceId"]).filter(|l| offer["paymentAccountId"].is_null() || l["paymentAccountId"] == offer["paymentAccountId"]);
            told.extend(link.map(|l| &l["id"]));
            plan_prices.push(plan["priceId"].clone());
            let mut entry = target("offer", text(plan, "id"), text(offer, "name"), (plans.len() > 1).then(|| text(plan, "name")), link.and_then(|l| l["url"].as_str()));
            entry["offerId"] = offer["id"].clone();
            out.push(entry);
        }
    }
    for product in &all(&ctx, "payments.products.list", "products", json!({ "limit": 200 })).await? {
        let prices: Vec<&Value> = list(product, "prices").iter().filter(|p| p["active"] == true).map(|p| &p["id"]).collect();
        if prices.is_empty() || prices.iter().any(|p| plan_prices.contains(p)) {
            continue;
        }
        let shown: Vec<&Value> = list(product, "prices").iter().filter(|p| p["active"] == true && p["inStore"] != false).map(|p| &p["id"]).collect();
        let link = if shown.is_empty() { &prices } else { &shown }.iter().find_map(|p| link_of(p));
        let page = sold_at.get(text(product, "id")).filter(|_| !shown.is_empty()).map(String::as_str);
        told.extend(link.filter(|_| page.is_none()).map(|l| &l["id"]));
        if let Some(url) = page.or(link.map(|l| text(l, "url"))) {
            out.push(target("product", text(product, "id"), text(product, "name"), None, Some(url)));
        }
    }
    for link in links.iter().filter(|l| !told.contains(&&l["id"])) {
        out.push(target("payment-link", text(link, "id"), link["name"].as_str().unwrap_or_default(), None, link["url"].as_str()));
    }
    Ok(json!({ "targets": out }))
}

pub fn tool() -> Tool {
    record_tool(Tool {
        name: "sites.link-targets.list",
        title: "List what a link can open",
        description: "The Sub-account's own places a button or link can open, each with the address to use: published pages, forms and webinars, Calendars, Offers and products where they are sold, and payment links, of those the caller may see. Each address stays right when the page is renamed or its site moves to another domain. An Offer's plan with a null url has no payment link yet: make one with payments.links.create.",
        input: z::object([]),
        output: z::object([(
            "targets",
            z::array(z::object([
                ("kind", z::enumeration(&["page", "form", "webinar", "calendar", "offer", "product", "payment-link"])),
                ("id", ID.clone().describe("The page, form, webinar project, Calendar, Offer plan, product or payment link.")),
                ("name", z::string()),
                ("of", z::string().nullable().describe("The site of a page, or the plan of an Offer that has several.")),
                ("url", z::string().nullable()),
                ("offerId", ID.clone().optional()),
            ])),
        )]),
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        calls: Some(Calls::Only(LOOKUPS.to_vec())),
        examples: vec![json!({})],
        handler: handler(targets),
        ..Tool::default()
    })
}

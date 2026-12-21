// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::attention::app_link;
use madops_base::context::Ctx;
use madops_base::db::{Db, Row};
use madops_base::error::Error;
use madops_base::indexmap::IndexMap;
use madops_base::record::{
    PRINCIPALS, Place, RecordUndoTarget, Restored, changed, db_of, invalid, kept, list_key, not_found, one, place_of, read_cursor, record_tool, rows,
    write_cursor,
};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, PublicToken, RoleAction, Tool, VisitorEntry, handler};
use madops_base::visibility::RecordVisibility;
use madops_base::{params, z};
use serde_json::{Value, json};

use crate::search::{ARTICLE_COLUMNS, LIVE, SUMMARY_COLUMNS, excerpt, published_matches};
use crate::{CENTRE, copy_rule, permission};

const COLUMNS: &str = "id, name, public, slug, version";
const SCOPE: &str = "sub_account_id = $1 AND account_id = $2";

pub struct Centre {
    id: String,
    name: String,
    pub public: bool,
    pub slug: String,
    version: i64,
}

impl Centre {
    fn from_row(row: Row) -> Self {
        Self {
            id: row.string("id"),
            name: row.string("name"),
            public: row.bool("public").unwrap_or_default(),
            slug: row.string("slug"),
            version: row.i64("version").unwrap_or_default(),
        }
    }

    pub async fn load(db: &Db, place: &Place, lock: bool) -> Result<Self, Error> {
        let lock = if lock { " FOR UPDATE" } else { "" };
        let sql = format!("SELECT {COLUMNS} FROM help_centres WHERE {SCOPE}{lock}");
        Ok(Self::from_row(
            one(db, &sql, params![&place.sub_account_id, &place.account_id])
                .await?
                .ok_or_else(not_found)?,
        ))
    }

    async fn reachable(ctx: &Ctx, place: &Place, slug: &Value) -> Result<Self, Error> {
        let sql = format!("SELECT {COLUMNS} FROM help_centres WHERE {SCOPE} AND slug = $3");
        let row = one(db_of(ctx)?, &sql, params![&place.sub_account_id, &place.account_id, slug])
            .await?
            .ok_or_else(not_found)?;
        let centre = Self::from_row(row);
        if !centre.public && ctx.tenant.principal.kind == PrincipalKind::Visitor {
            return Err(not_found().into());
        }
        Ok(centre)
    }

    async fn write(&self, db: &Db, place: &Place, name: &str, public: bool) -> Result<Self, Error> {
        let sql = format!("UPDATE help_centres SET name = $4, public = $5, version = version + 1 WHERE {SCOPE} AND id = $3 RETURNING {COLUMNS}");
        let row = one(db, &sql, params![&place.sub_account_id, &place.account_id, &self.id, name, public])
            .await?
            .ok_or_else(not_found)?;
        Ok(Self::from_row(row))
    }

    fn state(&self) -> Value {
        json!({"name": self.name, "public": self.public})
    }

    pub async fn url(&self, ctx: &Ctx) -> Result<Option<String>, Error> {
        let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
        theme
            .data()
            .and_then(|data| data["appHost"].as_str())
            .filter(|host| !host.is_empty())
            .map(|host| app_link(host, &format!("/help/{}", self.slug)))
            .transpose()
    }

    async fn output(&self, ctx: &Ctx) -> Result<Value, Error> {
        Ok(json!({"id": self.id, "name": self.name, "public": self.public, "slug": self.slug, "url": self.url(ctx).await?.unwrap_or_default()}))
    }
}

pub struct CentreUndo;

#[async_trait]
impl RecordUndoTarget for CentreUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let sql = format!("SELECT version FROM help_centres WHERE {SCOPE} AND id = $3 FOR UPDATE");
        Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id, id])
            .await?
            .and_then(|row| row.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _: Option<&Value>, _: Option<&Ctx>) -> Result<Restored, Error> {
        let sql = format!("SELECT {COLUMNS} FROM help_centres WHERE {SCOPE} AND id = $3");
        let row = one(db, &sql, params![&place.sub_account_id, &place.account_id, id])
            .await?
            .ok_or_else(not_found)?;
        let current = Centre::from_row(row);
        let name = state["name"].as_str().unwrap_or(&current.name);
        let public = state["public"].as_bool().unwrap_or(current.public);
        let after = current.write(db, place, name, public).await?;
        Ok(Restored {
            version: after.version,
            ..Restored::default()
        })
    }

    async fn describe(&self, db: &Db, place: &Place, id: &str, _: &RecordVisibility) -> Result<Option<String>, Error> {
        let sql = format!("SELECT name, public FROM help_centres WHERE {SCOPE} AND id = $3");
        let row = one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await?;
        Ok(Some(
            row.map(|row| {
                let visibility = if row.bool("public") == Some(true) { "public" } else { "private" };
                format!("it is now \"{}\", {visibility}", row.string("name"))
            })
            .unwrap_or_default(),
        ))
    }
}

async fn get(_: Value, ctx: Ctx) -> Result<Value, Error> {
    Centre::load(db_of(&ctx)?, &place_of(&ctx.tenant)?, false).await?.output(&ctx).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = Centre::load(db, &place, true).await?;
    let name = input["name"].as_str().map(js::trim).unwrap_or(&before.name);
    if name.is_empty() {
        return Err(invalid("name", "The name needs text; it cannot be empty or only spaces.").into());
    }
    let public = input["public"].as_bool().unwrap_or(before.public);
    if name == before.name && public == before.public {
        return Ok(kept(&ctx, before.output(&ctx).await?));
    }
    let after = before.write(db, &place, name, public).await?;
    changed(
        &ctx,
        CENTRE,
        &after.id,
        Some((&before.state(), before.version)),
        (&after.state(), after.version),
    );
    after.output(&ctx).await
}

fn article_ref(row: &Row) -> Value {
    json!({"slug": row.string("slug"), "title": row.string("title"), "category": row.value("category"), "excerpt": excerpt(row)})
}

async fn home(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let centre = Centre::reachable(&ctx, &place, &input["centre"]).await?;
    let limit = input["limit"].as_f64().unwrap_or(50.0) as usize;
    let key = list_key(&json!({"home": centre.id}));
    let offset = input["cursor"].as_str().map(|s| read_cursor(s, &key)).transpose()?.unwrap_or(0);
    let sql = format!(
        "SELECT {SUMMARY_COLUMNS} FROM help_articles a WHERE {LIVE}
                       ORDER BY lower(a.category) NULLS LAST, lower(a.title), a.id LIMIT {} OFFSET {offset}",
        limit + 1
    );
    let all = rows(db, &sql, params![&place.sub_account_id, &place.account_id]).await?;
    let cursor = (all.len() > limit).then(|| write_cursor(offset + limit as i64, &key));
    let mut groups = IndexMap::new();
    for row in all.iter().take(limit) {
        let category = row.str("category");
        let group = groups
            .entry(category.as_deref().map(js::to_lower))
            .or_insert_with(|| (category, Vec::new()));
        group.1.push(article_ref(row));
    }
    let categories: Vec<_> = groups
        .into_values()
        .map(|(name, articles)| json!({"name": name, "articles": articles}))
        .collect();
    let results = if let Some(query) = input["query"].as_str().filter(|s| !js::trim(s).is_empty()) {
        let matches = published_matches(db, &place, query, 50).await?.unwrap_or_default();
        Some(matches.iter().map(article_ref).collect::<Vec<_>>())
    } else {
        None
    };
    Ok(json!({"name": centre.name, "categories": categories, "results": results, "cursor": cursor}))
}

async fn article(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    Centre::reachable(&ctx, &place, &input["centre"]).await?;
    let sql = format!("SELECT {ARTICLE_COLUMNS} FROM help_articles a WHERE {LIVE} AND a.slug = $3");
    let row = one(db, &sql, params![&place.sub_account_id, &place.account_id, &input["article"]])
        .await?
        .ok_or_else(not_found)?;
    Ok(json!({
        "slug": row.value("slug"), "title": row.string("title"), "body": row.string("body"),
        "category": row.value("category"), "updatedAt": row.value("updated_at")
    }))
}

fn visitor() -> VisitorEntry {
    VisitorEntry {
        token: Arc::new(|input| {
            Some(PublicToken {
                kind: "helpdesk.centre".into(),
                value: input["centre"].as_str()?.to_owned(),
            })
        }),
        turnstile: false,
        host: false,
        portal_host: false,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}

pub fn tools() -> Vec<Tool> {
    let centre = z::object([
        ("id", z::uuid()),
        ("name", z::string()),
        ("public", z::boolean()),
        ("slug", z::string()),
        ("url", z::string()),
    ]);
    let reference = z::object([
        ("slug", z::string()),
        ("title", z::string()),
        ("category", z::string().nullable()),
        ("excerpt", z::string()),
    ]);
    let token = z::string().min(1).max(200);
    let mut visitors = PRINCIPALS.to_vec();
    visitors.push(PrincipalKind::Visitor);

    vec![
        record_tool(Tool {
            name: "help-centre.get",
            title: "Read the help centre",
            description: "The Sub-account's help centre: its name, whether it is public, its public token (slug) and its address on the Brand's host. It is public from the start, named after the Sub-account.",
            input: z::object([]),
            output: centre.clone(),
            permission: permission(RoleAction::View),
            copy: copy_rule(),
            examples: vec![json!({})],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "help-centre.update",
            title: "Change the help centre",
            description: "Renames the help centre, or makes it private (only Members in the Client Portal and AI agents read its articles) or public again.",
            input: z::object([("name", z::string().max(120).optional()), ("public", z::boolean().optional())]),
            output: centre,
            tables: vec!["help_centres"],
            action_class: ActionClass::Reversible,
            permission: permission(RoleAction::ManageSettings),
            copy: copy_rule(),
            examples: vec![json!({"name": "Acme help"}), json!({"public": false})],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "help-centre.home",
            title: "Open the help centre",
            description: "What a visitor sees on the help centre's home, with no sign-in: its name and the published articles by category (50 a page unless asked for up to 200, then a cursor for the next), and, with a query, what a search finds, best match first. A private help centre is not found to visitors.",
            input: z::object([
                ("centre", token.clone()),
                ("query", z::string().max(200).optional()),
                ("cursor", z::string().max(500).optional()),
                ("limit", z::coerce_number().int().min(1).max(200).optional()),
            ]),
            output: z::object([
                ("name", z::string()),
                (
                    "categories",
                    z::array(z::object([("name", z::string().nullable()), ("articles", z::array(reference.clone()))])),
                ),
                ("results", z::array(reference).nullable()),
                ("cursor", z::string().nullable()),
            ]),
            permission: permission(RoleAction::View),
            principals: visitors.clone(),
            visitor: Some(visitor()),
            copy: copy_rule(),
            examples: vec![
                json!({"centre": "help-0123456789abcdef01234567"}),
                json!({"centre": "help-0123456789abcdef01234567", "query": "return"}),
            ],
            handler: handler(home),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "help-centre.articles.get",
            title: "Open a help centre article",
            description: "A published article on its own page of the help centre, by its link's slug, with no sign-in. A draft, an unpublished or deleted article, or any article while the help centre is private, is not found to visitors.",
            input: z::object([("centre", token.clone()), ("article", token)]),
            output: z::object([
                ("slug", z::string()),
                ("title", z::string()),
                ("body", z::string()),
                ("category", z::string().nullable()),
                ("updatedAt", z::bounded_offset_instant()),
            ]),
            permission: permission(RoleAction::View),
            principals: visitors,
            visitor: Some(visitor()),
            copy: copy_rule(),
            examples: vec![json!({"centre": "help-0123456789abcdef01234567", "article": "how-to-return-an-item"})],
            handler: handler(article),
            ..Tool::default()
        }),
    ]
}

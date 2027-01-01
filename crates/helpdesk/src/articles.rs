// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::{Db, Row, database_now};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::{
    EXAMPLE_ID, ID, PRINCIPALS, Place, configuration, db_of, invalid, kept, list_key, one, place_of, read_cursor, record_tool, rows, text,
    write_cursor,
};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::centre::Centre;
use crate::html::clean_body;
use crate::search::{ARTICLE_COLUMNS, excerpt, published_matches, search_sql};
use crate::store::{article_out, article_url, free_slug, insert_article, live_article, log_article, state_of, write_article};
use crate::{copy_rule, permission};

async fn edited(db: &Db, place: &Place, input: &Value, mut state: Value, now: i64) -> Result<Value, Error> {
    if let Some(title) = input["title"].as_str() {
        state["title"] = js::trim(title).into();
    }
    if let Some(body) = input["body"].as_str() {
        state["body"] = clean_body(body).into();
    }
    if let Some(category) = input.get("category") {
        state["category"] = json!(category.as_str().map(js::trim).filter(|s| !s.is_empty()));
    }
    if let Some(status) = input.get("status") {
        state["status"] = status.clone();
    }
    if state["status"] == "published" {
        let title = state["title"].as_str().unwrap_or_default();
        if js::trim(title).is_empty() {
            return Err(invalid("title", "A published article needs a title; give it one, or keep it a draft.").into());
        }
        if state["slug"].is_null() {
            state["slug"] = free_slug(db, place, title).await?.into();
        }
        if state["publishedAt"].is_null() {
            state["publishedAt"] = iso_ms(now).into();
        }
    }
    Ok(state)
}

async fn output(ctx: &Ctx, place: &Place, row: &Row) -> Result<Value, Error> {
    let centre = Centre::load(db_of(ctx)?, place, false).await?;
    article_out(row, &centre, centre.url(ctx).await?.as_deref())
}

fn who_reads_it(mut article: Value) -> Value {
    if article["status"] == "published" {
        article["note"] = "It is in the help centre and the Client Portal. AI agents do not read help articles: they answer from their knowledge bases, so add what it says there too (knowledge-bases.sources.add) if one should know it.".into();
    }
    article
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let draft = json!({"title": "", "body": "", "category": null, "status": "draft", "slug": null, "publishedAt": null, "deletedAt": null});
    let state = edited(db, &place, &input, draft, ctx.now()).await?;
    let row = insert_article(db, &place, &new_id(), &state).await?;
    log_article(&ctx, None, &row);
    output(&ctx, &place, &row).await.map(who_reads_it)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_article(db, &place, input["id"].as_str().unwrap_or_default(), true).await?;
    let current = state_of(&before);
    let next = edited(db, &place, &input, current.clone(), ctx.now()).await?;
    let centre = Centre::load(db, &place, false).await?;
    let base = centre.url(&ctx).await?;
    if next == current {
        return Ok(kept(&ctx, who_reads_it(article_out(&before, &centre, base.as_deref())?)));
    }
    let after = write_article(db, &place, &before.string("id"), &next).await?;
    log_article(&ctx, Some(&before), &after);
    article_out(&after, &centre, base.as_deref()).map(who_reads_it)
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_article(db, &place, input["id"].as_str().unwrap_or_default(), false).await?;
    output(&ctx, &place, &row).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_article(db, &place, input["id"].as_str().unwrap_or_default(), true).await?;
    let mut next = state_of(&before);
    next["deletedAt"] = iso_ms(database_now(db).await?).into();
    let after = write_article(db, &place, &before.string("id"), &next).await?;
    log_article(&ctx, Some(&before), &after);
    output(&ctx, &place, &after).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input["limit"].as_f64().unwrap_or(50.0) as i64;
    let trash = input["trash"] == true;
    let mut filters = json!({});
    for name in ["status", "category", "query"] {
        if let Some(value) = input.get(name) {
            filters[name] = value.clone();
        }
    }
    filters["trash"] = trash.into();
    let key = list_key(&filters);
    let offset = input["cursor"].as_str().map(|s| read_cursor(s, &key)).transpose()?.unwrap_or(0);
    let mut params = vec![text(&place.sub_account_id), text(&place.account_id)];
    let mut filter = String::from("a.sub_account_id = $1 AND a.account_id = $2 AND a.deleted_at IS ");
    filter.push_str(if trash { "NOT NULL" } else { "NULL" });
    if let Some(status) = input["status"].as_str() {
        params.push(text(status));
        filter.push_str(&format!(" AND a.status = ${}", params.len()));
    }
    if let Some(category) = input["category"].as_str() {
        params.push(text(js::trim(category)));
        filter.push_str(&format!(" AND lower(a.category) = lower(${})", params.len()));
    }
    let mut order = String::from("a.created_at DESC, a.id DESC");
    if let Some(query) = input["query"].as_str().filter(|s| !js::trim(s).is_empty()) {
        if let Some((matches, rank)) = search_sql(query, &mut params) {
            filter.push_str(&format!(" AND {matches}"));
            order = format!("{rank} DESC, {order}");
        } else {
            filter.push_str(" AND FALSE");
        }
    }
    let sql = format!(
        "SELECT {ARTICLE_COLUMNS}, count(*) OVER () AS total FROM help_articles a WHERE {filter} ORDER BY {order} LIMIT {limit} OFFSET {offset}"
    );
    let found = rows(db, &sql, &params).await?;
    let count = if let Some(first) = found.first() {
        first.i64("total").unwrap_or_default()
    } else if offset > 0 {
        let sql = format!("SELECT count(*) AS n FROM help_articles a WHERE {filter}");
        one(db, &sql, &params).await?.and_then(|row| row.i64("n")).unwrap_or_default()
    } else {
        0
    };
    let centre = Centre::load(db, &place, false).await?;
    let base = centre.url(&ctx).await?;
    let articles = found
        .iter()
        .map(|row| article_out(row, &centre, base.as_deref()))
        .collect::<Result<Vec<_>, _>>()?;
    let end = offset + found.len() as i64;
    let cursor = (!found.is_empty() && end < count).then(|| write_cursor(end, &key));
    Ok(json!({"articles": articles, "count": count, "cursor": cursor}))
}

async fn search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input["limit"].as_f64().unwrap_or(10.0) as i64;
    let Some(found) = published_matches(db, &place, input["query"].as_str().unwrap_or_default(), limit).await? else {
        return Ok(json!({"articles": []}));
    };
    let centre = Centre::load(db, &place, false).await?;
    let base = centre.url(&ctx).await?;
    let mut articles = Vec::with_capacity(found.len());
    for row in found {
        articles.push(json!({
            "id": row.value("id"), "title": row.value("title"), "category": row.value("category"),
            "url": article_url(&row, &centre, base.as_deref())?, "excerpt": excerpt(&row),
        }));
    }
    Ok(json!({"articles": articles}))
}

pub fn tools() -> Vec<Tool> {
    let status = z::enumeration(&["draft", "published"]);
    let instant = z::bounded_offset_instant();
    let article = z::object([
        ("id", ID.clone()),
        ("title", z::string()),
        ("body", z::string()),
        ("category", z::string().nullable()),
        ("status", status.clone()),
        ("slug", z::string().nullable()),
        ("url", z::string().nullable()),
        ("publishedAt", instant.clone().nullable()),
        ("updatedAt", instant.clone()),
        ("deletedAt", instant.nullable()),
    ]);
    let fields = [
        ("title", z::string().max(300).optional()),
        ("body", z::string().max(500_000).optional()),
        ("category", z::string().trim().max(120).nullable().optional()),
        ("status", status.clone().optional()),
    ];
    let by_id = z::object([("id", ID.clone())]);
    let mut searchers = PRINCIPALS.to_vec();
    searchers.extend([PrincipalKind::LiveAiAgent, PrincipalKind::Member]);
    vec![
        record_tool(Tool {
            name: "help-articles.create",
            title: "Write a help article",
            description: "Writes a help article: a title, rich text (HTML; images from the media library by their links) and a category. It is a draft unless status is published, which needs a title and gives it its public link.",
            input: z::object(fields.clone()),
            output: article.clone().extend([("note", z::string().optional())]),
            tables: vec!["help_articles"],
            action_class: ActionClass::Reversible,
            permission: permission(RoleAction::Create),
            copy: configuration(),
            examples: vec![
                json!({"title": "How to return an item", "body": "<p>Bring it back within 30 days.</p>", "category": "Orders"}),
                json!({"title": "Shipping times", "status": "published"}),
            ],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "help-articles.update",
            title: "Change a help article",
            description: "Changes a help article's title, text, category or status: published puts it in the help centre (it needs a title), draft unpublishes it. Its link stays the same when its title changes.",
            input: by_id.clone().extend(fields),
            output: article.clone().extend([("note", z::string().optional())]),
            tables: vec!["help_articles"],
            action_class: ActionClass::Reversible,
            permission: permission(RoleAction::Edit),
            copy: configuration(),
            examples: vec![
                json!({"id": EXAMPLE_ID, "title": "Returns and exchanges"}),
                json!({"id": EXAMPLE_ID, "status": "draft"}),
            ],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "help-articles.get",
            title: "Read a help article",
            description: "One help article, with its public link while it is published and the help centre is public. One in the trash is not found.",
            input: by_id.clone(),
            output: article.clone(),
            permission: permission(RoleAction::View),
            copy: copy_rule(),
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "help-articles.list",
            title: "List help articles",
            description: "The help articles, drafts and published, newest first: by status, category, words in the title or text, or the trash instead. count is every match. At most 200 a page.",
            input: z::object([
                ("status", status.optional()),
                ("category", z::string().optional()),
                ("query", z::string().max(200).optional()),
                ("trash", z::query_boolean().optional()),
                ("cursor", z::string().optional()),
                ("limit", z::coerce_number().int().min(1).max(200).optional()),
            ]),
            output: z::object([
                ("articles", z::array(article.clone())),
                ("count", z::number().int().nonnegative()),
                ("cursor", z::string().nullable()),
            ]),
            permission: permission(RoleAction::View),
            copy: copy_rule(),
            examples: vec![
                json!({}),
                json!({"status": "published", "category": "Orders"}),
                json!({"query": "return"}),
            ],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "help-articles.delete",
            title: "Delete a help article",
            description: "Moves a help article to the trash: it leaves the help centre and the Client Portal. Undo brings it back as it was, at the same link.",
            input: by_id,
            output: article,
            tables: vec!["help_articles"],
            action_class: ActionClass::Reversible,
            permission: permission(RoleAction::Delete),
            copy: configuration(),
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "help-articles.search",
            title: "Search help articles",
            description: "Published help articles matching words, best match first, each with its link and an excerpt: for a reply in a conversation or on a Ticket, and the Client Portal. Drafts, unpublished and deleted articles are never offered.",
            input: z::object([
                ("query", z::string().trim().min(1).max(200)),
                ("limit", z::coerce_number().int().min(1).max(50).optional()),
            ]),
            output: z::object([(
                "articles",
                z::array(z::object([
                    ("id", ID.clone()),
                    ("title", z::string()),
                    ("category", z::string().nullable()),
                    ("url", z::string().nullable()),
                    ("excerpt", z::string()),
                ])),
            )]),
            permission: permission(RoleAction::View),
            principals: searchers,
            includes: vec!["brands.theme.get"],
            copy: copy_rule(),
            examples: vec![json!({"query": "return"})],
            handler: handler(search),
            ..Tool::default()
        }),
    ]
}

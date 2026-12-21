// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::kit::linked_objects;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::shared::templates::{Keyset, TEMPLATE_PAGE_SIZE, TemplateCard, card_matches, keyset_cursor, keyset_of, query_words, query_words_sql, text_preview};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::common::{accounts_here, content_of, instant, live_campaign, options, post_answer, post_notes, social_post, stored_media};
use crate::marketing::posts::{DraftInput, MEDIA_READ, draft_post};
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, load_row, log_change, obj, principal_of, rows_of, same_stored, text};

pub static TEMPLATE: ObjectKind = ObjectKind { stamped: true, ..ObjectKind::new("campaign-template", "campaign_templates", &["name", "type", "definition", "deleted_at"], Remove::Trash) };

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn stored_of(row: &Row) -> Value {
    let d = field(row, "definition").as_object().cloned().unwrap_or_default();
    json!({
        "text": d.get("text").and_then(Value::as_str).unwrap_or_default(),
        "media": d.get("media").filter(|m| m.is_array()).cloned().unwrap_or_else(|| json!([])),
        "link": d.get("link").filter(|l| l.is_string()).cloned().unwrap_or(Value::Null),
        "firstComment": d.get("firstComment").filter(|l| l.is_string()).cloned().unwrap_or(Value::Null),
        "notes": d.get("notes").and_then(Value::as_str).unwrap_or_default(),
        "networks": d.get("networks").filter(|n| n.is_object() || n.is_array()).cloned().unwrap_or_else(|| json!({})),
    })
}

fn template_out(row: &Row) -> Value {
    json!({
        "id": id_of(row),
        "name": text(field(row, "name")),
        "type": field(row, "type").clone(),
        "definition": stored_of(row),
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "updatedAt": iso_or_null(field(row, "updated_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
    })
}

fn card_of(row: &Row, linked: &BTreeSet<String>) -> TemplateCard {
    TemplateCard {
        id: id_of(row),
        kind: "social".into(),
        name: text(field(row, "name")),
        description: None,
        category: Some(text(field(row, "type"))),
        tags: Vec::new(),
        source: if linked.contains(&id_of(row)) { "shared-item".into() } else { "saved".into() },
        updated_at: iso_or_null(field(row, "updated_at")),
        preview: text_preview(stored_of(row).get("text").and_then(Value::as_str)),
        saved: None,
    }
}

async fn live_template(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    match load_row(db, place, &TEMPLATE, id, lock).await? {
        Some(row) if field(&row, "deleted_at").is_null() => Ok(row),
        _ => Err(not_found().into()),
    }
}

async fn name_taken(db: &Db, place: &Place, name: &str, except: Option<&str>) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(madops_base::z::js_trim(name)));
    params.push(except.map_or(Param::Null, Param::from));
    Ok(db
        .query("SELECT * FROM campaign_templates WHERE sub_account_id = $1 AND account_id = $2 AND lower(name) = lower($3) AND deleted_at IS NULL AND ($4::uuid IS NULL OR id <> $4)", &params)
        .await?
        .first()
        .map(crate::objects::row_of))
}

async fn media_file(ctx: &Ctx, id: &Value) -> Result<Option<Value>, Error> {
    Ok(match ctx.tools().call(MEDIA_READ, json!({ "id": id })).await? {
        CallResult::Ok { data, .. } => Some(data),
        CallResult::Err(_) => None,
    })
}

async fn keep_media(ctx: &Ctx, items: Option<&Vec<Value>>, path: &str) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for (i, item) in items.cloned().unwrap_or_default().iter().enumerate() {
        let file_id = item.get("fileId").cloned().unwrap_or(Value::Null);
        let url = item.get("url");
        let kind = item.get("kind");
        let seconds = item.get("seconds").cloned().unwrap_or(Value::Null);
        if !file_id.is_null() {
            let file = media_file(ctx, &file_id).await?;
            if let Some(f) = &file
                && f.get("deletedAt").is_none_or(Value::is_null)
                && matches!(f.get("kind").and_then(Value::as_str), Some("image" | "video"))
            {
                out.push(json!({ "fileId": file_id, "url": f.get("publicUrl").cloned().unwrap_or(Value::Null), "kind": f["kind"], "seconds": seconds, "bytes": f.get("size").cloned().unwrap_or(Value::Null), "name": f.get("name").cloned().unwrap_or(Value::Null) }));
                continue;
            }
            if url.is_none() || kind.is_none() {
                let what = item.get("name").cloned().or_else(|| file.as_ref().and_then(|f| f.get("name").cloned()));
                let said = match what {
                    None => "That file".to_owned(),
                    Some(w) => format!("\"{}\"", text(&w)),
                };
                return Err(invalid(format!("{path}.{i}.fileId"), format!("{said} is not in the media library (it may have been deleted); pick another file.")).into());
            }
        }
        let Some(url) = url else { return Err(invalid(format!("{path}.{i}"), "A media item is a media library file (fileId) or an https address (url).").into()) };
        let Some(kind) = kind else { return Err(invalid(format!("{path}.{i}.kind"), "An outside file needs its kind: image or video.").into()) };
        out.push(json!({ "fileId": null, "url": url, "kind": kind, "seconds": seconds, "bytes": item.get("bytes").cloned().unwrap_or(Value::Null), "name": item.get("name").cloned().unwrap_or_else(|| json!("")) }));
    }
    Ok(out)
}

async fn stored_from(ctx: &Ctx, d: &Value, base: Option<&Value>) -> Result<Value, Error> {
    let mut networks = Map::new();
    let source = d.get("networks").or_else(|| base.and_then(|b| b.get("networks"))).and_then(Value::as_object).cloned().unwrap_or_default();
    for (network, v) in &source {
        let mut entry = Map::new();
        if let Some(t) = v.get("text") {
            entry.insert("text".into(), t.clone());
        }
        if let Some(media) = v.get("media") {
            let kept_media = keep_media(ctx, media.as_array(), &format!("definition.networks.{network}.media")).await?;
            entry.insert("media".into(), Value::Array(kept_media));
        }
        if let Some(c) = v.get("firstComment") {
            entry.insert("firstComment".into(), c.clone());
        }
        if let Some(Value::Object(o)) = v.get("options")
            && !o.is_empty()
        {
            entry.insert("options".into(), Value::Object(o.clone()));
        }
        networks.insert(network.clone(), Value::Object(entry));
    }
    let from_base = |key: &str, empty: Value| base.and_then(|b| b.get(key)).cloned().unwrap_or(empty);
    let media = match d.get("media") {
        None => from_base("media", json!([])),
        Some(m) => Value::Array(keep_media(ctx, m.as_array(), "definition.media").await?),
    };
    Ok(json!({
        "text": d.get("text").cloned().unwrap_or_else(|| from_base("text", json!(""))),
        "media": media,
        "link": d.get("link").cloned().unwrap_or_else(|| from_base("link", Value::Null)),
        "firstComment": d.get("firstComment").cloned().unwrap_or_else(|| from_base("firstComment", Value::Null)),
        "notes": d.get("notes").cloned().unwrap_or_else(|| from_base("notes", json!(""))),
        "networks": networks,
    }))
}

async fn from_post(db: &Db, place: &Place, post: &Row) -> Result<Value, Error> {
    let c = content_of(post);
    let versions = c.get("versions").and_then(Value::as_object).cloned().unwrap_or_default();
    let ids: Vec<String> = versions.keys().cloned().collect();
    let accounts = accounts_here(db, place, &ids).await.unwrap_or_default();
    let mut networks = Map::new();
    for account in &accounts {
        let network = text(field(account, "network"));
        if let Some(v) = versions.get(&id_of(account))
            && !networks.contains_key(&network)
        {
            networks.insert(network, v.clone());
        }
    }
    Ok(json!({ "text": c["text"], "media": c["media"], "link": c["link"], "firstComment": c["firstComment"], "notes": text(field(post, "notes")), "networks": networks }))
}

fn as_input(m: &Value) -> Value {
    let mut out = Map::new();
    let seconds = m.get("seconds").cloned().unwrap_or(Value::Null);
    if !m.get("fileId").unwrap_or(&Value::Null).is_null() {
        out.insert("fileId".into(), m["fileId"].clone());
        if !seconds.is_null() {
            out.insert("seconds".into(), seconds);
        }
    } else {
        out.insert("url".into(), m.get("url").cloned().unwrap_or(Value::Null));
        out.insert("kind".into(), m.get("kind").cloned().unwrap_or(Value::Null));
        if !seconds.is_null() {
            out.insert("seconds".into(), seconds);
        }
        let bytes = m.get("bytes").cloned().unwrap_or(Value::Null);
        if !bytes.is_null() {
            out.insert("bytes".into(), bytes);
        }
    }
    Value::Object(out)
}

async fn still_there(ctx: &Ctx, media: &[Value]) -> Result<(), Error> {
    for m in media {
        let file_id = m.get("fileId").cloned().unwrap_or(Value::Null);
        if file_id.is_null() {
            continue;
        }
        let file = media_file(ctx, &file_id).await?;
        if file.as_ref().is_none_or(|f| !f.get("deletedAt").unwrap_or(&Value::Null).is_null()) {
            let what = if m.get("kind").and_then(Value::as_str) == Some("video") { "video" } else { "image" };
            let name = text(m.get("name").unwrap_or(&Value::Null));
            let shown = if name.is_empty() { text(&file_id) } else { name };
            return Err(invalid("id", format!("This template uses the {what} \"{shown}\", which is no longer in the media library. Change the template to use another file, then start the post again.")).into());
        }
    }
    Ok(())
}

async fn campaign_templates_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let name = text(&input["name"]);
    let stored = match input.get("campaignId").and_then(Value::as_str) {
        Some(campaign_id) => {
            let post = live_campaign(db, &place, campaign_id, false, Some("social")).await?;
            from_post(db, &place, &post).await?
        }
        None => stored_from(&ctx, input.get("definition").unwrap_or(&json!({})), None).await?,
    };
    if let Some(taken) = name_taken(db, &place, &name, None).await? {
        if same_stored(field(&taken, "definition"), &stored) {
            return Ok(kept(&ctx, template_out(&taken)));
        }
        return Err(invalid("name", format!("There is a template named \"{}\" already; choose another name, or change that one.", text(field(&taken, "name")))).into());
    }
    let row = insert_row(
        db,
        &place,
        &TEMPLATE,
        &obj(vec![("id", json!(madops_base::ids::new_id())), ("name", json!(name)), ("type", json!("social")), ("definition", stored), ("created_by", json!(principal_of(&ctx)))]),
    )
    .await?;
    log_change(&ctx, &TEMPLATE, None, &row);
    Ok(template_out(&row))
}

async fn campaign_templates_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_template(db, &place, &text(&input["id"]), true).await?;
    let mut values = Map::new();
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        if name_taken(db, &place, name, Some(&id_of(&before))).await?.is_some() {
            return Err(invalid("name", format!("There is a template named \"{name}\" already; choose another name.")).into());
        }
        values.insert("name".into(), json!(name));
    }
    if let Some(definition) = input.get("definition") {
        let base = stored_of(&before);
        values.insert("definition".into(), stored_from(&ctx, definition, Some(&base)).await?);
    }
    let (row, changed) = change_row(&ctx, db, &place, &TEMPLATE, &before, &values, false).await?;
    Ok(if changed { template_out(&row) } else { kept(&ctx, template_out(&row)) })
}

async fn campaign_templates_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = load_row(db, &place, &TEMPLATE, &text(&input["id"]), true).await? else { return Err(not_found().into()) };
    if !field(&before, "deleted_at").is_null() {
        return Ok(kept(&ctx, template_out(&before)));
    }
    let (row, _) = change_row(&ctx, db, &place, &TEMPLATE, &before, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    Ok(template_out(&row))
}

async fn campaign_templates_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(template_out(&live_template(db_of(&ctx)?, &place_of(&ctx.tenant)?, &text(&input["id"]), false).await?))
}

async fn campaign_templates_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let after = match keyset_of(input.get("cursor").and_then(Value::as_str), 2) {
        Some(Keyset::Problem(problem)) => return Err(invalid("cursor", problem).into()),
        Some(Keyset::Values(v)) => Some(v),
        None => None,
    };
    let mut params = place_params(&place);
    params.push(Param::array(&query_words(input.get("query").and_then(Value::as_str))));
    params.push(after.as_ref().map_or(Param::Null, |v| Param::from(v[0].as_str())));
    params.push(after.as_ref().map_or(Param::Null, |v| Param::from(v[1].as_str())));
    let sql = format!(
        "SELECT *, lower(name) AS name_key FROM campaign_templates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND {}
           AND ($4::text IS NULL OR lower(name) > $4 OR (lower(name) = $4 AND id > $5::uuid))
         ORDER BY lower(name), id LIMIT {}",
        query_words_sql("name || ' ' || coalesce(definition->>'text', '')", 3),
        TEMPLATE_PAGE_SIZE + 1
    );
    let found = rows_of(&db_of(&ctx)?.query(&sql, &params).await?);
    let page: Vec<&Row> = found.iter().take(TEMPLATE_PAGE_SIZE).collect();
    let next_cursor = match page.last() {
        Some(last) if found.len() > TEMPLATE_PAGE_SIZE => Value::String(keyset_cursor(&[text(field(last, "name_key")), id_of(last)])),
        _ => Value::Null,
    };
    let ids: Vec<String> = page.iter().map(|r| id_of(r)).collect();
    let linked = linked_objects(&ctx, &ids).await?;
    let category = input.get("category").and_then(Value::as_str);
    let source = input.get("source").and_then(Value::as_str);
    let shown: Vec<&&Row> = page.iter().filter(|row| card_matches(&card_of(row, &linked), None, category, source)).collect();
    let templates: Vec<Value> = shown.iter().map(|r| template_out(r)).collect();
    let cards: Vec<Value> = shown.iter().map(|r| serde_json::to_value(card_of(r, &linked)).unwrap_or(Value::Null)).collect();
    Ok(json!({ "templates": templates, "cards": cards, "nextCursor": next_cursor }))
}

async fn campaign_templates_use(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let template = live_template(db, &place, &text(&input["id"]), false).await?;
    let d = stored_of(&template);
    let networks = d["networks"].as_object().cloned().unwrap_or_default();
    let mut media: Vec<Value> = d["media"].as_array().cloned().unwrap_or_default();
    for v in networks.values() {
        media.extend(v.get("media").and_then(Value::as_array).cloned().unwrap_or_default());
    }
    still_there(&ctx, &media).await?;
    let account_ids: Option<Vec<String>> = input.get("accountIds").and_then(Value::as_array).map(|a| a.iter().map(text).collect());
    let accounts = match &account_ids {
        None => Vec::new(),
        Some(ids) => accounts_here(db, &place, ids).await?,
    };
    let mut versions = Map::new();
    for account in &accounts {
        if let Some(v) = networks.get(&text(field(account, "network"))) {
            let mut entry = Map::new();
            if let Some(t) = v.get("text") {
                entry.insert("text".into(), t.clone());
            }
            if let Some(m) = v.get("media").and_then(Value::as_array) {
                entry.insert("media".into(), Value::Array(m.iter().map(as_input).collect()));
            }
            if let Some(c) = v.get("firstComment") {
                entry.insert("firstComment".into(), c.clone());
            }
            if let Some(o) = v.get("options") {
                entry.insert("options".into(), o.clone());
            }
            versions.insert(id_of(account), Value::Object(entry));
        }
    }
    let draft = DraftInput {
        account_ids,
        group_id: input.get("groupId").and_then(Value::as_str).map(str::to_owned),
        text: d["text"].as_str().map(str::to_owned),
        media: Some(d["media"].as_array().cloned().unwrap_or_default().iter().map(as_input).collect()),
        link: Some(d["link"].clone()),
        first_comment: Some(d["firstComment"].clone()),
        versions: if versions.is_empty() { None } else { Some(versions) },
        notes: d["notes"].as_str().map(str::to_owned),
        tags: None,
        scheduled_at: Some(input.get("scheduledAt").cloned().unwrap_or(Value::Null)),
        template_id: Some(id_of(&template)),
    };
    let row = draft_post(&ctx, db, &place, &draft).await?;
    post_answer(db, &place, &row).await
}

pub fn template_tools() -> Vec<Tool> {
    vec![
        // campaign-templates.create
        record_tool(Tool {
            name: "campaign-templates.create",
            title: "Save a Campaign template",
            description: "Saves a template to start new drafts from: from a Campaign (campaignId: its content per network, media, link and notes, never its Channel accounts, audiences or dates), or from a definition. Each network's own version is kept by network. Names are unique in the Sub-account. An Account can link a template to Sub-accounts as a Shared item.",
            input: z::object([("name", z::string().trim().min(1).max(200)), ("campaignId", ID.clone().optional()), ("definition", z::object([("text", z::string().max(10000).optional()), ("media", z::array(z::object([("fileId", ID.clone().nullable().optional()), ("url", z::string().regex("^https:\\/\\/", Some("An https address.")).max(2000).optional()), ("kind", z::enumeration(&["image", "video"]).optional()), ("seconds", z::number().gte(0).lte(86400).nullable().optional()), ("bytes", z::number().int().gte(0).nullable().optional()), ("name", z::string().max(500).optional())])).max(20).optional()), ("link", z::string().regex("^https?:\\/\\/", Some("An http or https address.")).max(2000).nullable().optional()), ("firstComment", z::string().max(2200).nullable().optional()), ("notes", post_notes().optional()), ("networks", z::record(z::string().regex("^[a-z0-9][a-z0-9-]{0,62}$", Some("A network name, such as \"facebook\".")), z::object([("text", z::string().max(10000).optional()), ("media", z::array(z::object([("fileId", ID.clone().nullable().optional()), ("url", z::string().regex("^https:\\/\\/", Some("An https address.")).max(2000).optional()), ("kind", z::enumeration(&["image", "video"]).optional()), ("seconds", z::number().gte(0).lte(86400).nullable().optional()), ("bytes", z::number().int().gte(0).nullable().optional()), ("name", z::string().max(500).optional())])).max(20).optional()), ("firstComment", z::string().max(2200).nullable().optional()), ("options", options().optional())])).optional().describe("Each network's own version: its own text, media, first comment or settings (options, by the network's own names)."))]).optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("type", z::enumeration(&["social", "email", "ad", "profile-post"])), ("definition", z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable()), ("notes", z::string()), ("networks", z::record(z::string(), z::object([("text", z::string().optional()), ("media", z::array(stored_media()).optional()), ("firstComment", z::string().nullable().optional()), ("options", z::record(z::string(), z::union(vec![z::string(), z::number(), z::boolean(), z::null()])).optional())])))])), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["campaign_templates"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "copy", shared_items: "link", reason: Some("Templates are setup an Account shares and Snapshots carry.") },
            examples: vec![json!({ "name": "Weekly tip", "definition": { "text": "Tip of the week: " } }), json!({ "name": "Weekly tip", "campaignId": EXAMPLE_ID })],
            includes: vec!["media.files.get"],
            handler: handler(campaign_templates_create),
            ..Tool::default()
        }),
        // campaign-templates.update
        record_tool(Tool {
            name: "campaign-templates.update",
            title: "Change a Campaign template",
            description: "Changes a template's name or what it holds (only the parts given; networks, when given, replaces every network's version). Posts already started from it do not change. A linked copy of an Account's Shared item that is locked cannot be changed here.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("definition", z::object([("text", z::string().max(10000).optional()), ("media", z::array(z::object([("fileId", ID.clone().nullable().optional()), ("url", z::string().regex("^https:\\/\\/", Some("An https address.")).max(2000).optional()), ("kind", z::enumeration(&["image", "video"]).optional()), ("seconds", z::number().gte(0).lte(86400).nullable().optional()), ("bytes", z::number().int().gte(0).nullable().optional()), ("name", z::string().max(500).optional())])).max(20).optional()), ("link", z::string().regex("^https?:\\/\\/", Some("An http or https address.")).max(2000).nullable().optional()), ("firstComment", z::string().max(2200).nullable().optional()), ("notes", post_notes().optional()), ("networks", z::record(z::string().regex("^[a-z0-9][a-z0-9-]{0,62}$", Some("A network name, such as \"facebook\".")), z::object([("text", z::string().max(10000).optional()), ("media", z::array(z::object([("fileId", ID.clone().nullable().optional()), ("url", z::string().regex("^https:\\/\\/", Some("An https address.")).max(2000).optional()), ("kind", z::enumeration(&["image", "video"]).optional()), ("seconds", z::number().gte(0).lte(86400).nullable().optional()), ("bytes", z::number().int().gte(0).nullable().optional()), ("name", z::string().max(500).optional())])).max(20).optional()), ("firstComment", z::string().max(2200).nullable().optional()), ("options", options().optional())])).optional().describe("Each network's own version: its own text, media, first comment or settings (options, by the network's own names)."))]).optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("type", z::enumeration(&["social", "email", "ad", "profile-post"])), ("definition", z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable()), ("notes", z::string()), ("networks", z::record(z::string(), z::object([("text", z::string().optional()), ("media", z::array(stored_media()).optional()), ("firstComment", z::string().nullable().optional()), ("options", z::record(z::string(), z::union(vec![z::string(), z::number(), z::boolean(), z::null()])).optional())])))])), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["campaign_templates"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "copy", shared_items: "link", reason: Some("Templates are setup an Account shares and Snapshots carry.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "definition": { "text": "Tip of the week, new words" } }), json!({ "id": EXAMPLE_ID, "name": "Monday tip" })],
            includes: vec!["media.files.get"],
            handler: handler(campaign_templates_update),
            ..Tool::default()
        }),
        // campaign-templates.delete
        record_tool(Tool {
            name: "campaign-templates.delete",
            title: "Delete a Campaign template",
            description: "Puts a template in the trash; posts started from it stay. Undo brings it back.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("type", z::enumeration(&["social", "email", "ad", "profile-post"])), ("definition", z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable()), ("notes", z::string()), ("networks", z::record(z::string(), z::object([("text", z::string().optional()), ("media", z::array(stored_media()).optional()), ("firstComment", z::string().nullable().optional()), ("options", z::record(z::string(), z::union(vec![z::string(), z::number(), z::boolean(), z::null()])).optional())])))])), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["campaign_templates"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "copy", shared_items: "link", reason: Some("Templates are setup an Account shares and Snapshots carry.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(campaign_templates_delete),
            ..Tool::default()
        }),
        // campaign-templates.get
        record_tool(Tool {
            name: "campaign-templates.get",
            title: "Read a Campaign template",
            description: "One template: its name and what a new draft starts with (text, media, link, first comment, notes and each network's own version).",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("type", z::enumeration(&["social", "email", "ad", "profile-post"])), ("definition", z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable()), ("notes", z::string()), ("networks", z::record(z::string(), z::object([("text", z::string().optional()), ("media", z::array(stored_media()).optional()), ("firstComment", z::string().nullable().optional()), ("options", z::record(z::string(), z::union(vec![z::string(), z::number(), z::boolean(), z::null()])).optional())])))])), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "link", reason: Some("Templates are setup an Account shares and Snapshots carry.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(campaign_templates_get),
            ..Tool::default()
        }),
        // campaign-templates.list
        record_tool(Tool {
            name: "campaign-templates.list",
            title: "List Campaign templates",
            description: "The Sub-account's Campaign templates by name, those linked from the Account's Shared items included, also as template cards (cards: category is the template's type, source shared-item for a linked one).",
            input: z::object([("query", z::string().trim().max(200).optional().describe("Words in the template's name or description.")), ("category", z::string().trim().min(1).max(100).optional().describe("One category, as cards name it.")), ("source", z::enumeration(&["built-in", "saved", "shared-item"]).optional().describe("built-in (ours), saved (made here) or shared-item (the Account's).")), ("cursor", z::string().max(1000).optional().describe("nextCursor of the page before."))]),
            output: z::object([("templates", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("type", z::enumeration(&["social", "email", "ad", "profile-post"])), ("definition", z::object([("text", z::string()), ("media", z::array(stored_media())), ("link", z::string().nullable()), ("firstComment", z::string().nullable()), ("notes", z::string()), ("networks", z::record(z::string(), z::object([("text", z::string().optional()), ("media", z::array(stored_media()).optional()), ("firstComment", z::string().nullable().optional()), ("options", z::record(z::string(), z::union(vec![z::string(), z::number(), z::boolean(), z::null()])).optional())])))])), ("createdAt", instant()), ("updatedAt", instant())]))), ("cards", z::array(z::object([("id", z::string()), ("type", z::enumeration(&["funnel", "website", "store", "webinar", "blog", "form", "survey", "quiz", "email", "social", "ad", "whatsapp", "snippet", "document", "invoice", "estimate", "project", "workflow", "dashboard", "review-widget", "certificate", "custom-object", "snapshot-starter", "page-starter"])), ("name", z::string()), ("description", z::string().nullable()), ("category", z::string().nullable()), ("tags", z::array(z::string())), ("source", z::enumeration(&["built-in", "saved", "shared-item"])), ("updatedAt", z::string().nullable()), ("preview", z::discriminated_union("kind", vec![z::object([("kind", z::literal(json!("none")))]), z::object([("kind", z::literal(json!("text"))), ("text", z::string())]), z::object([("kind", z::literal(json!("frame"))), ("url", z::string())]), z::object([("kind", z::literal(json!("image"))), ("url", z::string())])])), ("saved", z::object([("by", z::string().nullable()), ("from", z::string().nullable())]).nullable().optional())]))), ("nextCursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "copy", shared_items: "link", reason: Some("Templates are setup an Account shares and Snapshots carry.") },
            examples: vec![json!({  })],
            includes: vec!["shared-items.copies.list"],
            handler: handler(campaign_templates_list),
            ..Tool::default()
        }),
        // campaign-templates.use
        record_tool(Tool {
            name: "campaign-templates.use",
            title: "Start a post from a Campaign template",
            description: "Starts a draft social post from a template: its text, media, link, first comment and notes, with no Channel account and no date unless given. Given accounts, each takes its network's own version from the template. A template whose library file was deleted since is refused, naming the file; no draft is made.",
            input: z::object([("id", ID.clone()), ("accountIds", z::array(ID.clone()).max(50).optional()), ("groupId", ID.clone().optional()), ("scheduledAt", instant().nullable().optional())]),
            output: social_post(),
            tables: vec!["campaigns"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A post is the Sub-account's own Campaign.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["media.files.get"],
            handler: handler(campaign_templates_use),
            ..Tool::default()
        }),
    ]
}

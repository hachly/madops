// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::{ID, list_param};
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::shared::templates::{Keyset, keyset_cursor, keyset_of};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::approval_state::{overdue_attention, watch_approval};
use crate::marketing::common::{CAMPAIGN, approval_state, campaign_status, instant, live_campaign};
use crate::marketing::email_campaigns::{email_content_of, email_out, jobs_of, live_email_statuses, no_hidden_fields};
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_slice, log_change, number, obj, principal_of, row_of, rows_of, str_list, text};

pub static EMAIL_FOLDER: ObjectKind = ObjectKind { stamped: true, ..ObjectKind::new("email-campaign-folder", "email_campaign_folders", &["name", "deleted_at"], Remove::Trash) };

const KEPT: &str = "Only a Campaign no email of which ever went out, and none is set to go, can be deleted: one that went holds its delivery and unsubscribe history.";
pub const WENT_OUT: &str = "email-logs.went-out";

pub struct SendsEmails {
    pub went_out: bool,
    pub waiting: bool,
}

pub async fn emails_of_sends(ctx: &Ctx, jobs: &[String]) -> Result<Option<SendsEmails>, Error> {
    let mut out = SendsEmails { went_out: false, waiting: false };
    for chunk in jobs.chunks(50) {
        match ctx.tools().call(WENT_OUT, json!({ "bulkJobIds": chunk })).await? {
            CallResult::Ok { data, .. } => {
                out.went_out = out.went_out || madops_base::js::truthy(&data["wentOut"]);
                out.waiting = out.waiting || madops_base::js::truthy(&data["waiting"]);
            }
            CallResult::Err(_) => return Ok(None),
        }
    }
    Ok(Some(out))
}

pub fn why_not_deleted(status: Option<&str>, emails: Option<&SendsEmails>) -> Option<String> {
    let stop = "Cancel it first: once cancelled, it can be deleted if none of its emails went out.";
    let file = "File it in a folder to tidy the list.";
    let Some(status) = status else { return Some(format!("This Campaign was sent or set to send, and where its send stands could not be read. {KEPT}")) };
    match status {
        "scheduled" => return Some(format!("This Campaign is scheduled to send. {KEPT} {stop}")),
        "sending" | "publishing" => return Some(format!("This Campaign is sending. {KEPT} {stop}")),
        "paused" => return Some(format!("This Campaign's send is paused. {KEPT} {stop}")),
        _ => {}
    }
    let Some(emails) = emails else { return Some(format!("Whether any email of this Campaign went out or still waits to go could not be read. {KEPT}")) };
    if emails.waiting {
        return Some(format!("Some of this Campaign's emails are still waiting to go (held for a later day, or queued to send). {KEPT} {stop}"));
    }
    if !emails.went_out {
        return None;
    }
    let said = if status == "cancelled" { "This Campaign was cancelled after some of its emails went out." } else { "This Campaign was sent: its emails went out." };
    Some(format!("{said} {KEPT} {file}"))
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn live_folder(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(id));
    let sql = format!("SELECT * FROM email_campaign_folders WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL {}", if lock { "FOR UPDATE" } else { "" });
    Ok(db.query(&sql, &params).await?.first().map(row_of))
}

async fn folder_or_404(db: &Db, place: &Place, id: &str, path: &str) -> Result<Row, Error> {
    live_folder(db, place, id, false).await?.ok_or_else(|| invalid(path, "No such folder: it was deleted, or it is not in this Sub-account.").into())
}

async fn name_taken(db: &Db, place: &Place, name: &str, except: Option<&str>) -> Result<bool, Error> {
    let mut params = place_params(place);
    params.push(Param::from(name));
    params.push(except.map_or(Param::Null, Param::from));
    let found = db.query("SELECT 1 FROM email_campaign_folders WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND lower(name) = lower($3) AND id IS DISTINCT FROM $4", &params).await?;
    Ok(!found.is_empty())
}

async fn folder_out(db: &Db, place: &Place, row: &Row) -> Result<Value, Error> {
    let mut params = place_params(place);
    params.push(Param::from(id_of(row)));
    let found = db.query("SELECT count(*) AS n FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND type = 'email' AND deleted_at IS NULL AND folder_id = $3", &params).await?;
    let n = found.first().map(row_of).map_or(0.0, |r| number(field(&r, "n")));
    Ok(json!({ "id": id_of(row), "name": text(field(row, "name")), "campaigns": crate::objects::js_number_value(n) }))
}

fn item_out(row: &Row, status: &str) -> Value {
    let c = email_content_of(row);
    let or_empty = |v: &Value| if v.is_null() { json!([]) } else { v.clone() };
    json!({
        "id": id_of(row),
        "name": text(field(row, "name")),
        "status": status,
        "subject": c["subject"],
        "templateName": c["templateName"],
        "folderId": if field(row, "filed").as_bool() == Some(true) { field(row, "folder_id").clone() } else { Value::Null },
        "scheduledAt": iso_or_null(field(row, "scheduled_at")),
        "approval": field(row, "approval").clone(),
        "abTest": !c["abTest"].is_null(),
        "tags": or_empty(field(row, "tags")),
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        "updatedAt": iso_or_null(field(row, "updated_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
    })
}

fn stored_for(wanted: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in wanted.iter().cloned().chain(["scheduled".to_owned(), "sending".to_owned()]) {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn like_escaped(q: &str) -> String {
    let mut out = String::from("%");
    for c in q.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

async fn email_campaigns_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
    let mut after: Option<(String, String)> = match keyset_of(input.get("cursor").and_then(Value::as_str), 2) {
        None => None,
        Some(Keyset::Problem(problem)) => return Err(invalid("cursor", problem).into()),
        Some(Keyset::Values(values)) => Some((values.first().cloned().unwrap_or_default(), values.get(1).cloned().unwrap_or_default())),
    };
    if let Some((at, id)) = &after
        && (madops_base::js::date_parse(at).is_none() || ID.parse(&json!(id)).is_err())
    {
        return Err(invalid("cursor", "That cursor is not one this list gave: pass nextCursor from its last page, or leave it out for the first.").into());
    }
    let wanted: Option<Vec<String>> = input.get("statuses").map(|s| {
        let mut out: Vec<String> = Vec::new();
        for x in str_list(s) {
            if !out.contains(&x) {
                out.push(x);
            }
        }
        out
    });
    let stored = wanted.as_ref().map(|w| stored_for(w));
    let q = input.get("q").and_then(Value::as_str).filter(|q| !q.is_empty()).map(like_escaped);
    let folder = input.get("folderId").and_then(Value::as_str).map(str::to_owned);
    let mut out: Vec<(Value, (String, String))> = Vec::new();
    let mut more = true;
    let mut round = 0;
    while round < 10 && out.len() <= limit && more {
        round += 1;
        let mut params = place_params(&place);
        params.push(stored.as_ref().map_or(Param::Null, |s| Param::array(s)));
        params.push(q.as_deref().map_or(Param::Null, Param::from));
        params.push(folder.as_deref().map_or(Param::Null, Param::from));
        params.push(after.as_ref().map_or(Param::Null, |a| Param::from(a.0.as_str())));
        params.push(after.as_ref().map_or(Param::Null, |a| Param::from(a.1.as_str())));
        params.push(Param::from((limit + 1) as i64));
        let batch = rows_of(
            &db.query(
                "SELECT *, to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS at_key, EXISTS (SELECT 1 FROM email_campaign_folders f WHERE f.sub_account_id = campaigns.sub_account_id AND f.account_id = campaigns.account_id AND f.id = campaigns.folder_id AND f.deleted_at IS NULL) AS filed FROM campaigns
            WHERE sub_account_id = $1 AND account_id = $2 AND type = 'email' AND deleted_at IS NULL
              AND ($3::text[] IS NULL OR status = ANY ($3::text[]))
              AND ($4::text IS NULL OR name ILIKE $4 OR content->>'subject' ILIKE $4)
              AND ($5::text IS NULL OR ($5 = 'none' AND NOT EXISTS (SELECT 1 FROM email_campaign_folders f WHERE f.sub_account_id = campaigns.sub_account_id AND f.account_id = campaigns.account_id AND f.id = campaigns.folder_id AND f.deleted_at IS NULL)) OR folder_id::text = $5)
              AND ($6::timestamptz IS NULL OR (updated_at, id) < ($6::timestamptz, $7::uuid))
            ORDER BY updated_at DESC, id DESC LIMIT $8",
                &params,
            )
            .await?,
        );
        more = batch.len() > limit;
        let live = live_email_statuses(&ctx, db, &place, &batch).await?;
        for row in &batch {
            let key = (text(field(row, "at_key")), id_of(row));
            after = Some(key.clone());
            let status = live.get(&id_of(row)).cloned().unwrap_or_else(|| text(field(row, "status")));
            if wanted.as_ref().is_none_or(|w| w.contains(&status)) {
                out.push((item_out(row, &status), key));
            }
            if out.len() > limit {
                break;
            }
        }
    }
    let page: Vec<&(Value, (String, String))> = out.iter().take(limit).collect();
    let next_cursor = match page.last() {
        Some(last) if out.len() > limit => Some(keyset_cursor(&[last.1.0.clone(), last.1.1.clone()])),
        _ => match &after {
            Some(a) if more => Some(keyset_cursor(&[a.0.clone(), a.1.clone()])),
            _ => None,
        },
    };
    Ok(json!({ "campaigns": page.iter().map(|p| p.0.clone()).collect::<Vec<_>>(), "nextCursor": next_cursor }))
}

async fn folders_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = rows_of(
        &db.query(
            "SELECT f.id, f.name, (SELECT count(*) FROM campaigns c WHERE c.sub_account_id = f.sub_account_id AND c.account_id = f.account_id AND c.type = 'email' AND c.deleted_at IS NULL AND c.folder_id = f.id) AS n
           FROM email_campaign_folders f WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.deleted_at IS NULL ORDER BY lower(f.name), f.id",
            &place_params(&place),
        )
        .await?,
    );
    let unfiled = db
        .query(
            "SELECT count(*) AS n FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND type = 'email' AND deleted_at IS NULL AND NOT EXISTS (SELECT 1 FROM email_campaign_folders f WHERE f.sub_account_id = campaigns.sub_account_id AND f.account_id = campaigns.account_id AND f.id = campaigns.folder_id AND f.deleted_at IS NULL)",
            &place_params(&place),
        )
        .await?;
    let unfiled = unfiled.first().map(row_of).map_or(0.0, |r| number(field(&r, "n")));
    Ok(json!({
        "folders": found.iter().map(|f| json!({ "id": id_of(f), "name": text(field(f, "name")), "campaigns": crate::objects::js_number_value(number(field(f, "n"))) })).collect::<Vec<_>>(),
        "unfiled": crate::objects::js_number_value(unfiled),
    }))
}

async fn folders_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let name = text(&input["name"]);
    let mut params = place_params(&place);
    params.push(Param::from(name.as_str()));
    let same = db.query("SELECT * FROM email_campaign_folders WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND lower(name) = lower($3)", &params).await?;
    if let Some(same) = same.first().map(row_of) {
        return Ok(kept(&ctx, folder_out(db, &place, &same).await?));
    }
    let row = insert_row(db, &place, &EMAIL_FOLDER, &obj(vec![("id", json!(madops_base::ids::new_id())), ("name", json!(name)), ("created_by", json!(principal_of(&ctx)))])).await?;
    log_change(&ctx, &EMAIL_FOLDER, None, &row);
    folder_out(db, &place, &row).await
}

async fn folders_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = live_folder(db, &place, &text(&input["id"]), true).await? else { return Err(not_found().into()) };
    let name = text(&input["name"]);
    if name_taken(db, &place, &name, Some(&id_of(&before))).await? {
        return Err(invalid("name", format!("There is already a folder named \"{name}\".")).into());
    }
    let (row, changed) = change_row(&ctx, db, &place, &EMAIL_FOLDER, &before, &obj(vec![("name", json!(name))]), false).await?;
    let out = folder_out(db, &place, &row).await?;
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn folders_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = live_folder(db, &place, &text(&input["id"]), true).await? else { return Err(not_found().into()) };
    let mut params = place_params(&place);
    params.push(Param::from(id_of(&before)));
    let inside = rows_of(&db.query("SELECT * FROM campaigns WHERE sub_account_id = $1 AND account_id = $2 AND type = 'email' AND folder_id = $3 ORDER BY id FOR UPDATE", &params).await?);
    let mut moved = Vec::new();
    for campaign in &inside {
        change_row(&ctx, db, &place, &CAMPAIGN, campaign, &obj(vec![("folder_id", Value::Null)]), true).await?;
        moved.push(id_of(campaign));
    }
    change_row(&ctx, db, &place, &EMAIL_FOLDER, &before, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    Ok(json!({ "id": id_of(&before), "moved": moved }))
}

async fn email_campaigns_move(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if let Some(folder) = input["folderId"].as_str() {
        folder_or_404(db, &place, folder, "folderId").await?;
    }
    let mut ids: Vec<String> = Vec::new();
    for id in str_list(&input["ids"]) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let (mut moved, mut already) = (Vec::new(), Vec::new());
    for (i, id) in ids.iter().enumerate() {
        let row = match live_campaign(db, &place, id, true, Some("email")).await {
            Ok(row) => row,
            Err(_) => return Err(invalid(format!("ids.{i}"), "No such email Campaign: it was deleted, or it is not in this Sub-account.").into()),
        };
        let (_, changed) = change_row(&ctx, db, &place, &CAMPAIGN, &row, &obj(vec![("folder_id", input["folderId"].clone())]), true).await?;
        if changed { moved.push(id.clone()) } else { already.push(id.clone()) }
    }
    let out = json!({ "moved": moved, "kept": already });
    Ok(if moved.is_empty() { kept(&ctx, out) } else { out })
}

async fn email_campaigns_duplicate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let source = live_campaign(db, &place, &text(&input["id"]), false, Some("email")).await?;
    let content = email_content_of(&source);
    no_hidden_fields(&ctx, &[("subject", content["subject"].as_str()), ("previewText", content["previewText"].as_str())])?;
    let still_there = match field(&source, "folder_id").as_str() {
        None => None,
        Some(folder) => live_folder(db, &place, folder, false).await?,
    };
    let name = match input.get("name").and_then(Value::as_str) {
        Some(n) => n.to_owned(),
        None => js_slice(&format!("{} (copy)", text(field(&source, "name"))), 0, Some(200)),
    };
    let row = insert_row(
        db,
        &place,
        &CAMPAIGN,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("type", json!("email")),
            ("name", json!(name)),
            ("status", json!("draft")),
            ("scheduled_at", Value::Null),
            ("content", content),
            ("tags", if field(&source, "tags").is_null() { json!([]) } else { field(&source, "tags").clone() }),
            ("notes", json!(text(field(&source, "notes")))),
            ("folder_id", still_there.as_ref().map_or(Value::Null, |f| json!(id_of(f)))),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &CAMPAIGN, None, &row);
    ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.drafted", obj(vec![("campaignId", json!(id_of(&row))), ("copiedFrom", json!(id_of(&source)))])));
    email_out(&ctx, &row, None).await
}

async fn email_campaigns_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_campaign(db, &place, &text(&input["id"]), true, Some("email")).await?;
    let has_send = !jobs_of(&before).is_empty();
    let stored = text(field(&before, "status"));
    let status = match live_email_statuses(&ctx, db, &place, std::slice::from_ref(&before)).await?.get(&id_of(&before)) {
        Some(s) => Some(s.clone()),
        None if has_send && (stored == "scheduled" || stored == "sending") => None,
        None => Some(stored.clone()),
    };
    let emails = emails_of_sends(&ctx, &jobs_of(&before)).await?;
    if let Some(why) = why_not_deleted(status.as_deref(), emails.as_ref()) {
        return Err(invalid("id", why).into());
    }
    let (row, _) = change_row(&ctx, db, &place, &CAMPAIGN, &before, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    watch_approval(db, &row, ctx.now()).await?;
    let mut data = obj(vec![("campaignId", json!(id_of(&row)))]);
    if stored == "waiting-approval" {
        data.insert("attentionResolved".into(), json!(overdue_attention(&id_of(&row))));
    }
    ctx.activity.event(BusinessEventInput::new("marketing.email-campaign.deleted", data));
    email_out(&ctx, &row, None).await
}

pub fn email_list_tools() -> Vec<Tool> {
    vec![
        // email-campaigns.list
        record_tool(Tool {
            name: "email-campaigns.list",
            title: "List email Campaigns",
            description: "Every email Campaign of the Sub-account, newest change first, a page at a time (cursor): by status as its send stands (draft, waiting-approval, scheduled, sending, paused, sent, failed, cancelled; one whose every email went reads sent), by folder (folderId, or none for those in no folder), and searched by name or subject (q).",
            input: madops_base::kit::list_query::with_query(z::object([("statuses", list_param(z::enumeration(&["draft", "waiting-approval", "scheduled", "sending", "paused", "sent", "failed", "cancelled"])).optional()), ("folderId", z::union(vec![ID.clone(), z::literal(json!("none"))]).optional()), ("q", z::string().trim().max(200).optional()), ("limit", z::coerce_number().int().gte(1).lte(100).optional()), ("cursor", z::string().max(200).optional())]), "q"),
            output: z::object([("campaigns", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("status", campaign_status()), ("subject", z::string()), ("templateName", z::string()), ("folderId", ID.clone().nullable()), ("scheduledAt", instant().nullable()), ("approval", approval_state()), ("abTest", z::boolean().describe("Whether it tests a second version.")), ("tags", z::array(z::string())), ("createdAt", instant()), ("updatedAt", instant())]))), ("nextCursor", z::string().nullable())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({  }), json!({ "statuses": ["sent"], "q": "newsletter" })],
            includes: vec!["records.bulk.status"],
            handler: madops_base::kit::list_query::query_as("q", handler(email_campaigns_list)),
            ..Tool::default()
        }),
        // email-campaigns.folders.list
        record_tool(Tool {
            name: "email-campaigns.folders.list",
            title: "List email Campaign folders",
            description: "The folders email Campaigns are filed in, by name, each with how many Campaigns it holds.",
            input: z::object([]),
            output: z::object([("folders", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("campaigns", z::number().int().describe("How many email Campaigns are filed in it."))]))), ("unfiled", z::number().int().describe("How many email Campaigns are in no folder."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({  })],
            handler: handler(folders_list),
            ..Tool::default()
        }),
        // email-campaigns.folders.create
        record_tool(Tool {
            name: "email-campaigns.folders.create",
            title: "Add an email Campaign folder",
            description: "Adds a folder to file email Campaigns in. Names are unique in any letter case: asked again for a name a folder has, it answers that folder.",
            input: z::object([("name", z::string().trim().min(1).max(100))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("campaigns", z::number().int().describe("How many email Campaigns are filed in it."))]),
            tables: vec!["email_campaign_folders"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "name": "Monthly newsletters" })],
            handler: handler(folders_create),
            ..Tool::default()
        }),
        // email-campaigns.folders.update
        record_tool(Tool {
            name: "email-campaigns.folders.update",
            title: "Rename an email Campaign folder",
            description: "Renames a folder of email Campaigns. Names are unique, in any letter case.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(100))]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("campaigns", z::number().int().describe("How many email Campaigns are filed in it."))]),
            tables: vec!["email_campaign_folders"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Seasonal offers" })],
            handler: handler(folders_update),
            ..Tool::default()
        }),
        // email-campaigns.folders.delete
        record_tool(Tool {
            name: "email-campaigns.folders.delete",
            title: "Delete an email Campaign folder",
            description: "Puts a folder of email Campaigns in the trash. Its Campaigns move to the top level; none is deleted. Undo puts the folder back with its Campaigns.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("moved", z::array(ID.clone()).describe("The Campaigns that moved to the top level."))]),
            tables: vec!["email_campaign_folders", "campaigns"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(folders_delete),
            ..Tool::default()
        }),
        // email-campaigns.move
        record_tool(Tool {
            name: "email-campaigns.move",
            title: "File email Campaigns in a folder",
            description: "Files email Campaigns in a folder, or at the top level with folderId null, whatever their status; nothing about what they send changes. One undo takes each back.",
            input: z::object([("ids", z::array(ID.clone()).min(1).max(100)), ("folderId", ID.clone().nullable())]),
            output: z::object([("moved", z::array(ID.clone())), ("kept", z::array(ID.clone()).describe("Those already in that folder."))]),
            tables: vec!["campaigns"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "ids": [EXAMPLE_ID], "folderId": null })],
            handler: handler(email_campaigns_move),
            ..Tool::default()
        }),
        // email-campaigns.duplicate
        record_tool(Tool {
            name: "email-campaigns.duplicate",
            title: "Duplicate an email Campaign",
            description: "Copies an email Campaign, whatever its status, as a new draft in the same folder: its template, subject, preview text, sender, reply-to, audience, Purpose, A/B test, tags and notes, named \"<name> (copy)\" unless name is given. Its time, approval, sends and results are not copied.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional())]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["campaigns"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(email_campaigns_duplicate),
            ..Tool::default()
        }),
        // email-campaigns.delete
        record_tool(Tool {
            name: "email-campaigns.delete",
            title: "Delete an email Campaign",
            description: "Use this to put an email Campaign in the trash (off the list, its folder and the calendar) when no email of it went out and none is set to go: a draft, one waiting for approval, or one cancelled or failed before any email went. One scheduled, sending, paused, or with emails waiting (held for a later day by a warming domain, though it reads sent) is refused: cancel it first (email-campaigns.cancel). One from which any email went out, even one cancelled or failed partway, is refused: file it in a folder (email-campaigns.move). Its delivery and unsubscribe history stay. An approval asked for it no longer opens, and Undo puts it back as it was. When Email cannot say whether any went out or waits, it is refused.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("type", z::literal(json!("email"))), ("name", z::string()), ("status", campaign_status()), ("scheduledAt", instant().nullable()), ("templateId", ID.clone()), ("templateName", z::string()), ("subject", z::string()), ("previewText", z::string()), ("from", z::string().nullable()), ("fromName", z::string().nullable()), ("replyTo", z::string().nullable().describe("Where replies go: an address on a verified sending domain; null: the tracked reply address, so replies come back to Conversations.")), ("audience", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone())), ("exclude", z::object([("smartLists", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("tags", z::array(z::string())), ("contactIds", z::array(ID.clone()))]))])), ("purpose", z::string()), ("abTest", z::object([("variant", z::object([("subject", z::string().nullable()), ("previewText", z::string().nullable()), ("templateId", ID.clone().nullable()), ("templateName", z::string().nullable())]).describe("The second version: what differs from the first (null: as the first).")), ("testPercent", z::number().int().describe("The share of the recipients the test goes to, split evenly between the two versions.")), ("waitHours", z::number().int()), ("judgeBy", z::enumeration(&["opens", "clicks"])), ("status", z::enumeration(&["draft", "testing", "decided", "cancelled", "failed"]).describe("draft until sent; testing until the wait ends; decided once the winner went to the rest.")), ("winner", z::enumeration(&["a", "b"]).nullable()), ("decideAt", instant().nullable()), ("decidedAt", instant().nullable())]).nullable().describe("Its A/B test, or null for none.")), ("sendWindow", z::object([("days", z::array(z::number().int())), ("from", z::string()), ("to", z::string())]).nullable().describe("The weekdays (0 Sunday to 6 Saturday) and hours it sends in, in the Sub-account's time zone (each recipient's with recipientTimeZone); null: any time.")), ("recipientTimeZone", z::boolean().describe("A scheduled send goes at the same local time in each recipient's time zone (the Contact's, else the Sub-account's).")), ("tags", z::array(z::string())), ("notes", z::string()), ("approval", approval_state()), ("approvalComment", z::string().nullable()), ("contentVersion", z::number().int()), ("createdAt", instant()), ("updatedAt", instant())]),
            tables: vec!["campaigns"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own Campaigns, not configuration.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["records.bulk.status", "email-logs.went-out"],
            handler: handler(email_campaigns_delete),
            ..Tool::default()
        }),
    ]
}

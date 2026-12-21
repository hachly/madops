// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::marketing::common::instant;
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, load_row, log_change, number, obj, principal_of, rows_of};
use crate::reputation::common::{SOURCE, Sites, label_of, sites_of};

pub static QR: ObjectKind = ObjectKind::new("review-qr-code", "review_qr_codes", &["name", "source_id", "link_id", "qr_url", "deleted_at"], Remove::Trash);

const LINK_CREATE: &str = "links.create";
const LINK_UPDATE: &str = "links.update";
const LINK_STATS: &str = "links.stats";
const LINK_RENDER: &str = "links.qr.render";

fn qr_out(sites: &Sites, row: &Row, site: Option<&str>, scans: f64) -> Value {
    json!({
        "id": id_of(row),
        "name": z::value_string(field(row, "name")),
        "sourceId": field(row, "source_id").clone(),
        "siteLabel": site.map(|s| label_of(sites, s)),
        "linkId": z::value_string(field(row, "link_id")),
        "qrUrl": z::value_string(field(row, "qr_url")),
        "scans": crate::objects::js_number_value(scans),
        "createdAt": iso_or_null(field(row, "created_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
    })
}

async fn destination_of(db: &Db, place: &Place, source_id: Option<&str>) -> Result<(Value, Option<String>), Error> {
    let Some(source_id) = source_id else { return Ok((json!({ "reviewPage": true }), None)) };
    let source = load_row(db, place, &SOURCE, source_id, false).await?;
    let Some(source) = source.filter(|s| field(s, "status").as_str() != Some("disconnected")) else {
        return Err(invalid("sourceId", "Not a connected review site of this Sub-account.").into());
    };
    Ok((json!({ "url": z::value_string(field(&source, "review_url")) }), Some(z::value_string(field(&source, "site")))))
}

async fn scans_of(ctx: &Ctx, row: &Row, from: Option<&str>, to: Option<&str>) -> Result<f64, Error> {
    let from = from.map(str::to_owned).or_else(|| iso_or_null(field(row, "created_at"))).unwrap_or_else(|| madops_base::json::iso_ms(0));
    let to = to.map_or_else(|| madops_base::json::iso_ms(ctx.now() + 60_000), str::to_owned);
    let got = ctx.tools().call(LINK_STATS, json!({ "id": z::value_string(field(row, "link_id")), "from": from, "to": to })).await?;
    Ok(match got {
        CallResult::Ok { data, .. } => number(data.get("scans").filter(|s| !s.is_null()).unwrap_or(&json!(0))),
        CallResult::Err(_) => 0.0,
    })
}

pub async fn qr_scans(ctx: &Ctx, place: &Place, from: &str, to: &str) -> Result<(usize, f64), Error> {
    let codes = rows_of(
        &db_of(ctx)?
            .query("SELECT * FROM review_qr_codes WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL", &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())])
            .await?,
    );
    let mut scans = 0.0;
    for code in &codes {
        scans += scans_of(ctx, code, Some(from), Some(to)).await?;
    }
    Ok((codes.len(), scans))
}

async fn site_of(db: &Db, place: &Place, row: &Row) -> Result<Option<String>, Error> {
    let Some(id) = field(row, "source_id").as_str() else { return Ok(None) };
    Ok(load_row(db, place, &SOURCE, id, false).await?.map(|s| z::value_string(field(&s, "site"))))
}

async fn live_code(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Row, Error> {
    let row = load_row(db, place, &QR, id, lock).await?;
    row.filter(|r| field(r, "deleted_at").is_null()).ok_or_else(|| not_found().into())
}

fn called(result: CallResult) -> Result<Value, Error> {
    match result {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn review_qr_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let source_id = input.get("sourceId").and_then(Value::as_str);
    let (destination, site) = destination_of(db_of(&ctx)?, &place, source_id).await?;
    let made = called(ctx.tools().call(LINK_CREATE, json!({ "kind": "qr", "name": input["name"], "destination": destination })).await?)?;
    let link = &made["link"];
    if link.is_null() {
        return Err(Error::other("links.create made no QR code"));
    }
    let db = db_of(&ctx)?;
    let row = insert_row(
        db,
        &place,
        &QR,
        &obj(vec![
            ("id", json!(madops_base::ids::new_id())),
            ("name", input["name"].clone()),
            ("source_id", json!(source_id)),
            ("link_id", link["id"].clone()),
            ("qr_url", link["qrUrl"].clone()),
            ("created_by", json!(principal_of(&ctx))),
        ]),
    )
    .await?;
    log_change(&ctx, &QR, None, &row);
    Ok(qr_out(&sites, &row, site.as_deref(), 0.0))
}

async fn review_qr_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let id = z::value_string(&input["id"]);
    let first = live_code(db_of(&ctx)?, &place, &id, false).await?;
    let mut values = Row::new();
    let name = input.get("name");
    if let Some(name) = name {
        values.insert("name".into(), name.clone());
    }
    match input.get("sourceId") {
        Some(source_id) if source_id != field(&first, "source_id") => {
            let (destination, _) = destination_of(db_of(&ctx)?, &place, source_id.as_str()).await?;
            values.insert("source_id".into(), source_id.clone());
            let mut ask = json!({ "id": z::value_string(field(&first, "link_id")), "destination": destination });
            if let Some(name) = name {
                ask["name"] = name.clone();
            }
            called(ctx.tools().call(LINK_UPDATE, ask).await?)?;
        }
        _ => {
            if let Some(name) = name
                && name != field(&first, "name")
            {
                called(ctx.tools().call(LINK_UPDATE, json!({ "id": z::value_string(field(&first, "link_id")), "name": name })).await?)?;
            }
        }
    }
    let db = db_of(&ctx)?;
    let before = live_code(db, &place, &id, true).await?;
    let (row, changed) = change_row(&ctx, db, &place, &QR, &before, &values, false).await?;
    let site = site_of(db, &place, &row).await?;
    let scans = scans_of(&ctx, &row, None, None).await?;
    let out = qr_out(&sites, &row, site.as_deref(), scans);
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn review_qr_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = z::value_string(&input["id"]);
    let Some(row) = load_row(db, &place, &QR, &id, true).await? else { return Err(not_found().into()) };
    if !field(&row, "deleted_at").is_null() {
        return Ok(kept(&ctx, json!({ "id": id_of(&row), "deleted": true })));
    }
    if let CallResult::Err(error) = ctx.tools().call(LINK_UPDATE, json!({ "id": z::value_string(field(&row, "link_id")), "delete": true })).await?
        && error.code.as_str() != "not_found"
        && error.code.as_str() != "forbidden"
    {
        return Err(error.into());
    }
    let tx = db_of(&ctx)?;
    let Some(now) = load_row(tx, &place, &QR, &id, true).await? else { return Err(not_found().into()) };
    change_row(&ctx, tx, &place, &QR, &now, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
    Ok(json!({ "id": id_of(&row), "deleted": true }))
}

async fn review_qr_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let from = input.get("from").and_then(Value::as_str);
    let to = input.get("to").and_then(Value::as_str);
    if let (Some(from), Some(to)) = (from, to)
        && madops_base::js::date_parse(to) < madops_base::js::date_parse(from)
    {
        return Err(invalid("to", "The period ends before it starts.").into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sites = sites_of(&ctx).await?;
    let found = rows_of(
        &db.query(
            "SELECT q.*, s.site FROM review_qr_codes q LEFT JOIN review_sources s ON s.sub_account_id = q.sub_account_id AND s.account_id = q.account_id AND s.id = q.source_id
          WHERE q.sub_account_id = $1 AND q.account_id = $2 AND q.deleted_at IS NULL ORDER BY q.created_at DESC, q.id DESC LIMIT 200",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())],
        )
        .await?,
    );
    let mut codes = Vec::new();
    let mut total = 0.0;
    for row in &found {
        let scans = scans_of(&ctx, row, from, to).await?;
        total += scans;
        codes.push(qr_out(&sites, row, field(row, "site").as_str(), scans));
    }
    Ok(json!({ "codes": codes, "scans": crate::objects::js_number_value(total) }))
}

async fn review_qr_render(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = live_code(db_of(&ctx)?, &place_of(&ctx.tenant)?, &z::value_string(&input["id"]), false).await?;
    called(ctx.tools().call(LINK_RENDER, json!({ "id": z::value_string(field(&row, "link_id")), "format": input["format"] })).await?)
}

pub fn qr_tools() -> Vec<Tool> {
    vec![
        // review-qr.create
        record_tool(Tool {
            name: "review-qr.create",
            title: "Make a review QR code",
            description: "Makes a QR code people scan to leave a review: it opens the review page, or one review site's page when sourceId names a connected site. Its scans are counted (review-qr.list); review-qr.render draws it as SVG, PNG or PDF. It also shows in Sites' list of links.",
            input: z::object([("name", z::string().trim().min(1).max(200)), ("sourceId", ID.clone().optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("sourceId", ID.clone().nullable()), ("siteLabel", z::string().nullable()), ("linkId", ID.clone()), ("qrUrl", z::string()), ("scans", z::number().int().gte(0)), ("createdAt", instant())]),
            tables: vec!["review_qr_codes"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Create },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own printed codes.") },
            examples: vec![json!({ "name": "Front desk" }), json!({ "name": "Receipts", "sourceId": EXAMPLE_ID })],
            includes: vec!["links.create"],
            handler: handler(review_qr_create),
            ..Tool::default()
        }),
        // review-qr.update
        record_tool(Tool {
            name: "review-qr.update",
            title: "Change a review QR code",
            description: "Renames a review QR code, or changes the page it opens (sourceId: a connected review site, null for the review page); the printed code keeps working and opens the new page.",
            input: z::object([("id", ID.clone()), ("name", z::string().trim().min(1).max(200).optional()), ("sourceId", ID.clone().nullable().optional())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("sourceId", ID.clone().nullable()), ("siteLabel", z::string().nullable()), ("linkId", ID.clone()), ("qrUrl", z::string()), ("scans", z::number().int().gte(0)), ("createdAt", instant())]),
            tables: vec!["review_qr_codes"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own printed codes.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Front desk, left" }), json!({ "id": EXAMPLE_ID, "sourceId": null })],
            includes: vec!["links.update"],
            handler: handler(review_qr_update),
            ..Tool::default()
        }),
        // review-qr.delete
        record_tool(Tool {
            name: "review-qr.delete",
            title: "Delete a review QR code",
            description: "Deletes a review QR code: its printed code stops opening the review page. Undo brings it back.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("deleted", z::boolean())]),
            tables: vec!["review_qr_codes"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "reputation", action: RoleAction::Delete },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own printed codes.") },
            examples: vec![json!({ "id": EXAMPLE_ID })],
            includes: vec!["links.update"],
            handler: handler(review_qr_delete),
            ..Tool::default()
        }),
        // review-qr.list
        record_tool(Tool {
            name: "review-qr.list",
            title: "List review QR codes",
            description: "The review QR codes, newest first, each with its scans in the period (from, to), else since it was made, and the total.",
            input: z::object([("from", instant().optional()), ("to", instant().optional())]),
            output: z::object([("codes", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("sourceId", ID.clone().nullable()), ("siteLabel", z::string().nullable()), ("linkId", ID.clone()), ("qrUrl", z::string()), ("scans", z::number().int().gte(0)), ("createdAt", instant())]))), ("scans", z::number().int().gte(0))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own printed codes.") },
            examples: vec![json!({  }), json!({ "from": "2027-01-01T00:00:00.000Z", "to": "2027-02-01T00:00:00.000Z" })],
            includes: vec!["links.stats"],
            handler: handler(review_qr_list),
            ..Tool::default()
        }),
        // review-qr.render
        record_tool(Tool {
            name: "review-qr.render",
            title: "Download a review QR code",
            description: "A review QR code as a PNG, SVG or PDF file to print (contentBase64), with the address it holds (encodes).",
            input: z::object([("id", ID.clone()), ("format", z::enumeration(&["svg", "png", "pdf"]))]),
            output: z::object([("contentType", z::string()), ("contentBase64", z::string()), ("encodes", z::string())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "reputation", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("A Sub-account's own printed codes.") },
            examples: vec![json!({ "id": EXAMPLE_ID, "format": "svg" })],
            includes: vec!["links.qr.render"],
            handler: handler(review_qr_render),
            ..Tool::default()
        }),
    ]
}

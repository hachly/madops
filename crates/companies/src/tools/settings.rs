// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::{
    ID, Place, RecordUndoTarget, Restored, configuration, db_of, invalid, json_object, link_labels_between, load_link_label, one, place_of, record_tool, text,
};
use madops_base::shared::js;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::visibility::RecordVisibility;
use madops_base::z;
use serde_json::{Value, json};

use crate::schemas::SETTINGS;

pub const SETTINGS_KIND: &str = "company-settings";

pub struct SettingsRow {
    pub id: String,
    pub auto_link: bool,
    pub link_label_id: Option<String>,
    pub version: i64,
}

pub async fn load_settings(db: &Db, place: &Place, lock: bool) -> Result<SettingsRow, Error> {
    if lock {
        db.query(
            "INSERT INTO company_settings (sub_account_id, account_id, id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            &[text(&place.sub_account_id), text(&place.account_id), text(new_id())],
        )
        .await?;
    }
    let sql = format!("SELECT id, auto_link, link_label_id, version FROM company_settings WHERE sub_account_id = $1 AND account_id = $2 {}", if lock { "FOR UPDATE" } else { "" });
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    Ok(match row {
        Some(row) => SettingsRow {
            id: row.string("id"),
            auto_link: row.bool("auto_link").unwrap_or(false),
            link_label_id: row.str("link_label_id"),
            version: row.i64("version").unwrap_or(0),
        },
        None => SettingsRow { id: String::new(), auto_link: false, link_label_id: None, version: 0 },
    })
}

async fn write_settings(db: &Db, place: &Place, auto_link: bool, link_label_id: Option<&str>) -> Result<i64, Error> {
    let row = one(
        db,
        "UPDATE company_settings SET auto_link = $3, link_label_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 RETURNING version",
        &[text(&place.sub_account_id), text(&place.account_id), Param::from(auto_link), Param::from(link_label_id.map(str::to_owned))],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(0))
}

pub fn out(settings: &SettingsRow) -> Value {
    out_of(settings.auto_link, settings.link_label_id.as_deref())
}

fn out_of(auto_link: bool, link_label_id: Option<&str>) -> Value {
    json!({ "autoLink": auto_link, "linkLabelId": link_label_id })
}

pub struct SettingsUndo;

#[async_trait]
impl RecordUndoTarget for SettingsUndo {
    async fn lock_version(&self, db: &Db, place: &Place, _record_id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM company_settings WHERE sub_account_id = $1 AND account_id = $2 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, _record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let auto_link = state.get("autoLink") == Some(&Value::Bool(true));
        let link_label_id = state.get("linkLabelId").and_then(Value::as_str);
        Ok(Restored { version: write_settings(db, place, auto_link, link_label_id).await?, also_changed: None, put: None })
    }

    async fn describe(&self, db: &Db, place: &Place, _record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let now = load_settings(db, place, false).await?;
        Ok(Some(format!("it is now {}", if now.auto_link { "on" } else { "off" })))
    }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = load_settings(db, &place, true).await?;
    let auto_link = input.get("autoLink").and_then(Value::as_bool).unwrap_or(before.auto_link);
    let mut link_label_id = match input.get("linkLabelId") {
        None => before.link_label_id.clone(),
        Some(id) => id.as_str().map(str::to_owned),
    };
    if let Some(id) = &link_label_id
        && Some(id) != before.link_label_id.as_ref()
    {
        let label = load_link_label(db, &place, id).await?;
        let joins = label.is_some_and(|l| {
            let mut kinds = [l.from_kind.clone(), l.to_kind.clone()];
            kinds.sort_by(|a, b| js::cmp16(a, b));
            l.deleted_at.is_none() && kinds.join(",") == "company,contact"
        });
        if !joins {
            return Err(invalid("linkLabelId", format!("There is no link label {id} between Contacts and Companies.")).into());
        }
    }
    if auto_link
        && link_label_id.is_none()
        && let Some(automatic) = link_labels_between(db, &place, "contact", "company").await?.into_iter().find(|l| l.automatic)
    {
        link_label_id = Some(automatic.id);
    }
    if auto_link == before.auto_link && link_label_id == before.link_label_id {
        return Ok(kept(&ctx, out(&before)));
    }
    let version = write_settings(db, &place, auto_link, link_label_id.as_deref()).await?;
    let after = out_of(auto_link, link_label_id.as_deref());
    ctx.activity.change(ChangeLine::new(SETTINGS_KIND, &before.id, Some(json_object(&out(&before))), Some(json_object(&after)), Some(before.version), version));
    Ok(after)
}

pub fn update_tool() -> Tool {
    record_tool(Tool {
        name: "companies.settings.update",
        title: "Set how Contacts link to Companies",
        description: "Turns on or off linking Contacts to Companies automatically: a Contact added or imported with an email on a business domain is linked to the Company with that domain, made when missing, with the chosen link label. Turning it on with no label uses the label marked automatic for Contacts and Companies.",
        input: z::object([("autoLink", z::boolean().optional()), ("linkLabelId", ID.clone().nullable().optional())]),
        output: SETTINGS.clone(),
        tables: vec!["company_settings"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "companies", action: RoleAction::ManageSettings },
        copy: configuration(),
        examples: vec![json!({ "autoLink": true }), json!({ "autoLink": false })],
        handler: handler(update),
        ..Tool::default()
    })
}

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(out(&load_settings(db_of(&ctx)?, &place_of(&ctx.tenant)?, false).await?))
}

pub fn get_tool() -> Tool {
    record_tool(Tool {
        name: "companies.settings.get",
        title: "Read how Contacts link to Companies",
        description: "Whether Contacts are linked to Companies automatically, and the link label used. A new Sub-account has it off. The Contacts tools read it when they add or import Contacts, and call companies.contacts.link when it is on.",
        input: z::object([]),
        output: SETTINGS.clone(),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "companies", action: RoleAction::View },
        copy: configuration(),
        examples: vec![json!({})],
        handler: handler(get),
        ..Tool::default()
    })
}

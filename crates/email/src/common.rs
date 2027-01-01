// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::is_uuid;
use madops_base::params;
use madops_base::record::access::require_right;
use madops_base::record::hooks::can_see;
use madops_base::record::state::find_records;
use madops_base::record::{Place, acting_user, invalid, one};
use madops_base::shared::email::normalise_email;
use madops_base::shared::js;
use madops_base::tool::RoleAction;
use serde_json::Value;

pub fn lower(value: &str) -> String {
    js::to_lower(js::trim(value))
}

pub fn address_at(field: &str, raw: &str) -> Result<String, ToolError> {
    normalise_email(raw).ok_or_else(|| invalid(field, format!("{} is not an email address.", serde_json::to_string(raw).unwrap_or_default())))
}

pub fn address_key(raw: &str) -> String {
    normalise_email(raw).unwrap_or_else(|| lower(raw))
}

pub struct BusinessAddresses {
    own: Vec<String>,
    shared_domain: String,
}

impl BusinessAddresses {
    pub async fn of(db: &Db, place: &Place) -> Result<Self, Error> {
        let found = madops_base::record::rows(
            db,
            "SELECT address FROM email_senders WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
             UNION SELECT address FROM email_mailboxes WHERE sub_account_id = $1 AND account_id = $2 AND status <> 'disconnected'",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())],
        )
        .await?;
        Ok(Self { own: found.iter().map(|r| address_key(&r.string("address"))).collect(), shared_domain: lower(&crate::providers::email().zones().neutral_domain) })
    }

    pub fn holds(&self, raw: &str) -> bool {
        self.own.contains(&address_key(raw)) || self.shares(raw)
    }

    pub fn shares(&self, raw: &str) -> bool {
        address_key(raw).rsplit_once('@').is_some_and(|(_, domain)| domain == self.shared_domain)
    }
}

pub async fn sent_by_us(db: &Db, place: &Place, message_id: Option<&str>) -> Result<bool, Error> {
    let Some(id) = message_id.map(|id| js::trim(id).trim_matches(['<', '>'])).filter(|id| !id.is_empty()) else { return Ok(false) };
    let local = id.rsplit_once('@').map_or(id, |(local, _)| local);
    let found = one(
        db,
        "SELECT 1 FROM email_messages WHERE sub_account_id = $1 AND account_id = $2 AND (provider_id IN ($3, $4) OR id = $5)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(format!("<{id}>")),
            Param::from(local),
            Param::from(is_uuid(local).then(|| local.to_owned())),
        ],
    )
    .await?;
    Ok(found.is_some())
}

pub async fn require_settings(ctx: &Ctx, place: &Place, what: &str) -> Result<(), Error> {
    require_right(ctx, place, "email", RoleAction::ManageSettings, what).await
}

pub async fn call_tool(ctx: &Ctx, name: &str, input: Value, key: Option<String>) -> Result<CallResult, Error> {
    match key {
        None => ctx.tools().call(name, input).await,
        Some(key) => ctx.tools().call_with(name, input, NestedCallOptions { key: Some(key), ..NestedCallOptions::default() }).await,
    }
}

pub fn pass_up(error: ToolError) -> Error {
    Error::Tool(error)
}

pub async fn take_email_message(ctx: &Ctx, message_id: Option<&str>, dispatcher: bool) -> Result<(), Error> {
    let Some(message_id) = message_id else { return Ok(()) };
    let name = if dispatcher { "conversations.dispatch.take" } else { "conversations.messages.take" };
    match call_tool(ctx, name, serde_json::json!({ "id": message_id }), None).await? {
        CallResult::Err(error) if error.code != ErrorCode::UnknownTool => Err(pass_up(error)),
        _ => Ok(()),
    }
}

pub async fn contact_of(ctx: &Ctx, id: &str) -> Result<Option<Value>, Error> {
    match call_tool(ctx, "contacts.get", serde_json::json!({ "id": id }), Some(format!("contact:{id}"))).await? {
        CallResult::Ok { data, .. } => Ok(Some(data)),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        CallResult::Err(error) => Err(pass_up(error)),
    }
}

pub async fn sees_contact(ctx: &Ctx, db: &Db, place: &Place, contact_id: Option<&str>) -> Result<bool, Error> {
    let Some(contact_id) = contact_id else { return Ok(true) };
    let found = find_records(db, place, &[contact_id.to_owned()], false).await?;
    let Some(record) = found.get(contact_id) else { return Ok(true) };
    Ok(can_see(ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids))
}

pub fn user_of(ctx: &Ctx) -> Option<String> {
    acting_user(&ctx.tenant)
}

pub async fn sub_account_name(db: &Db, place: &Place) -> Result<String, Error> {
    let row = one(db, "SELECT name FROM sub_accounts WHERE id = $1 AND account_id = $2", params![place.sub_account_id.as_str(), place.account_id.as_str()]).await?;
    Ok(row.and_then(|r| r.str("name")).unwrap_or_else(|| "this business".to_owned()))
}

static CONTROLS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\p{Cc}+").expect("a fixed pattern"));

pub async fn sender_name(db: &Db, place: &Place, display_name: Option<&str>) -> Result<String, Error> {
    match display_name {
        Some(name) => Ok(name.to_owned()),
        None => Ok(js::trim(&CONTROLS.replace_all(&sub_account_name(db, place).await?, " ")).to_owned()),
    }
}

pub fn offset_of(cursor: Option<&str>) -> i64 {
    let n = match cursor {
        None => 0.0,
        Some(text) => js::number(text),
    };
    if n.is_finite() && n.fract() == 0.0 && n > 0.0 { n as i64 } else { 0 }
}

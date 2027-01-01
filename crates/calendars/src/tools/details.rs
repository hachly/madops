// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{CallResult, Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::kit::{NewPublicToken, add_public_token, bearer_text, new_bearer};
use madops_base::record::util::not_found;
use madops_base::record::{LINK_NAME, db_of, place_of};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{PublicToken, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::booking::{BookingRow, booking_trashed, load_booking, visible_booking};
use crate::defs;
use madops_base::shared::wall_clock::known_time_zone;
use crate::schemas::{email_address, id, instant};
use crate::store::{Find, get_object, kinds};
use crate::tools::bookings::agent_visitor;
use crate::tools::common::{str_of, whole_links};
use crate::tools::pages::page_names;

pub const DETAILS_TOKEN: &str = "calendars.booking-details";
const DETAILS_DAYS: i64 = 7;

fn token_schema() -> z::Schema {
    z::string().min(1).max(200)
}

pub fn details_link(id: &str, token: &str) -> String {
    format!("/book/details/{id}/{token}")
}

async fn booking_of<'a>(ctx: &'a Ctx, id: &str, token: &str) -> Result<(&'a Db, BookingRow), Error> {
    if !token.starts_with(&format!("{id}.")) {
        return Err(ToolError::new(ErrorCode::Unauthenticated, "This link does not open that booking.").into());
    }
    let db = db_of(ctx)?;
    let Some(row) = load_booking(db, &place_of(&ctx.tenant)?, id).await? else { return Err(not_found().into()) };
    Ok((db, row))
}

async fn typed_by(ctx: &Ctx, visitor_id: &str) -> Result<Option<Value>, Error> {
    let CallResult::Ok { data, .. } = ctx.tools().call("live-chat.details.get", json!({ "visitorId": visitor_id })).await? else { return Ok(None) };
    let typed = json!({ "firstName": data["firstName"], "lastName": data["lastName"], "email": data["email"] });
    Ok(Some(typed).filter(|t| t.as_object().is_some_and(|t| t.values().any(|v| !v.is_null()))))
}

async fn link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("");
    let row = visible_booking(&ctx, db, &place, id, false).await?.row;
    if row.status == "cancelled" || booking_trashed(db, &place, &row.id).await? {
        return Err(not_found().into());
    }
    let expires_at = ctx.now() + DETAILS_DAYS * 86_400_000;
    let chat = match str_of(&input, "visitorId").filter(|_| ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent) {
        Some(visitor) if typed_by(&ctx, visitor).await?.is_some() => format!("{visitor}."),
        _ => String::new(),
    };
    let value = format!("{id}.{chat}{}", new_bearer());
    let token = add_public_token(db, &NewPublicToken { kind: DETAILS_TOKEN.to_owned(), value: Some(value), expires_at: Some(expires_at), plain: false }).await?;
    Ok(kept(&ctx, whole_links(&ctx, json!({ "link": details_link(id, &token), "expiresAt": iso_ms(expires_at) })).await?))
}

async fn read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let token = str_of(&input, "token").unwrap_or("");
    let (db, row) = booking_of(&ctx, str_of(&input, "id").unwrap_or(""), token).await?;
    let typed = match token.split('.').collect::<Vec<_>>()[..] {
        [_, visitor, _] => typed_by(&ctx, visitor).await?,
        _ => None,
    };
    let place = place_of(&ctx.tenant)?;
    let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let names = page_names(db, &place).await;
    Ok(json!({
        "business": names.business,
        "country": names.country,
        "calendar": str_of(&cal.data, "name"),
        "start": iso_ms(row.start_at),
        "end": iso_ms(row.end_at),
        "timeZone": row.time_zone,
        "cancelled": row.status == "cancelled",
        "typed": typed,
    }))
}

async fn save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (_, row) = booking_of(&ctx, str_of(&input, "id").unwrap_or(""), str_of(&input, "token").unwrap_or("")).await?;
    let person = json!({ "contactId": row.contact_id, "firstName": input.get("firstName"), "lastName": input.get("lastName"), "email": input.get("email"), "updatesMatched": true });
    let options = NestedCallOptions { visitor_field_keys: Some(vec![format!("{LINK_NAME}{}", row.id)]), ..Default::default() };
    if let Err(error) = ctx.tools().call_with("contacts.upsert", person, options).await?.into_result() {
        return Err(ToolError::new(ErrorCode::InvalidInput, error.message.clone()).with_field("email", error.message).into());
    }
    Ok(json!({ "saved": true }))
}

pub fn tools() -> Vec<Tool> {
    let details_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(|input: &Value| Some(PublicToken { kind: DETAILS_TOKEN.to_owned(), value: str_of(input, "token").unwrap_or("").to_owned() }));
    vec![
        Tool {
            input: z::object([("id", id()), ("visitorId", id().optional().describe("The live chat visitor a Live AI agent booked for: the page opens with what they typed in that chat filled in."))]),
            output: z::object([("link", z::string()), ("expiresAt", instant())]),
            handler: handler(link),
            ..defs::calendars_bookings_details_link()
        },
        Tool {
            input: z::object([("id", id()), ("token", bearer_text(token_schema()))]),
            output: z::object([
                ("business", z::string()),
                ("country", z::string().nullable().describe("The business's country, whose clock the page shows; null when it names none.")),
                ("calendar", z::string()),
                ("start", instant()),
                ("end", instant()),
                ("timeZone", known_time_zone()),
                ("cancelled", z::boolean()),
                ("typed", z::object([("firstName", z::string().nullable()), ("lastName", z::string().nullable()), ("email", z::string().nullable())]).nullable().describe("What the person typed in the live chat the link was made in, to fill in the form; null for any other link. Never what is on file.")),
            ]),
            visitor: agent_visitor(vec!["live-chat.details.get"], true, details_token.clone()),
            handler: handler(read),
            ..defs::calendars_bookings_details_get()
        },
        Tool {
            input: z::object([
                ("id", id()),
                ("token", bearer_text(token_schema())),
                ("firstName", z::string().trim().min(1).max(200)),
                ("lastName", z::string().trim().min(1).max(200)),
                ("email", email_address()),
            ]),
            output: z::object([("saved", z::boolean())]),
            visitor: agent_visitor(vec!["contacts.upsert"], true, details_token),
            handler: handler(save),
            ..defs::calendars_bookings_details_save()
        },
    ]
}

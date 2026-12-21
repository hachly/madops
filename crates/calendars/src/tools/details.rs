// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::kit::{NewPublicToken, add_public_token, remove_public_token};
use madops_base::record::util::not_found;
use madops_base::record::{db_of, place_of};
use madops_base::tool::{PublicToken, Tool, handler};
use madops_base::z;
use rand::RngExt;
use serde_json::{Value, json};

use crate::booking::{BookingRow, booking_trashed, load_booking, visible_booking};
use crate::defs;
use crate::schemas::{email_address, id, instant, time_zone};
use crate::store::{Find, get_object, kinds};
use crate::tools::bookings::agent_visitor;
use crate::tools::common::str_of;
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

async fn link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("");
    let row = visible_booking(&ctx, db, &place, id, false).await?.row;
    if row.status == "cancelled" || booking_trashed(db, &place, &row.id).await? {
        return Err(not_found().into());
    }
    let expires_at = ctx.now() + DETAILS_DAYS * 86_400_000;
    let mut bytes = [0u8; 18];
    rand::rng().fill(&mut bytes[..]);
    let value = format!("{id}.{}", base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes));
    let token = add_public_token(db, &NewPublicToken { kind: DETAILS_TOKEN.to_owned(), value: Some(value), expires_at: Some(expires_at), uuid: false }).await?;
    Ok(kept(&ctx, json!({ "link": details_link(id, &token), "expiresAt": iso_ms(expires_at) })))
}

async fn read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (db, row) = booking_of(&ctx, str_of(&input, "id").unwrap_or(""), str_of(&input, "token").unwrap_or("")).await?;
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
    }))
}

async fn save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let token = str_of(&input, "token").unwrap_or("");
    let (db, row) = booking_of(&ctx, str_of(&input, "id").unwrap_or(""), token).await?;
    let updated = ctx
        .tools()
        .call("contacts.update", json!({ "id": row.contact_id, "firstName": input.get("firstName"), "lastName": input.get("lastName"), "email": input.get("email") }))
        .await?;
    if let Err(error) = updated.into_result() {
        return Err(ToolError::new(ErrorCode::InvalidInput, error.message.clone()).with_field("email", error.message).into());
    }
    remove_public_token(db, DETAILS_TOKEN, token).await?;
    Ok(json!({ "saved": true }))
}

pub fn tools() -> Vec<Tool> {
    let details_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(|input: &Value| Some(PublicToken { kind: DETAILS_TOKEN.to_owned(), value: str_of(input, "token").unwrap_or("").to_owned() }));
    vec![
        Tool {
            input: z::object([("id", id())]),
            output: z::object([("link", z::string()), ("expiresAt", instant())]),
            handler: handler(link),
            ..defs::calendars_bookings_details_link()
        },
        Tool {
            input: z::object([("id", id()), ("token", token_schema())]),
            output: z::object([
                ("business", z::string()),
                ("country", z::string().nullable().describe("The business's country, whose clock the page shows; null when it names none.")),
                ("calendar", z::string()),
                ("start", instant()),
                ("end", instant()),
                ("timeZone", time_zone()),
                ("cancelled", z::boolean()),
            ]),
            visitor: agent_visitor(Vec::new(), true, details_token.clone()),
            handler: handler(read),
            ..defs::calendars_bookings_details_get()
        },
        Tool {
            input: z::object([
                ("id", id()),
                ("token", token_schema()),
                ("firstName", z::string().trim().min(1).max(200)),
                ("lastName", z::string().trim().min(1).max(200)),
                ("email", email_address()),
            ]),
            output: z::object([("saved", z::boolean())]),
            visitor: agent_visitor(Vec::new(), true, details_token),
            handler: handler(save),
            ..defs::calendars_bookings_details_save()
        },
    ]
}

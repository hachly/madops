// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::context::{CallResult, Ctx};
use madops_base_core::db::{Db, Param};
use madops_base_core::error::Error;
use madops_base_shared::form_fields::FormField;
use madops_base_shared::phone::normalise_phone;
use serde_json::{Map, Value, json};

use crate::country::phone_country;
use crate::hooks::chat_made;
use crate::schemas::PURPOSE;
use crate::util::{Place, one, rows, text};

pub async fn confirmed_addresses(db: &Db, place: &Place, contact_id: &str) -> Result<Vec<String>, Error> {
    addresses(db, place, contact_id, true).await
}

pub async fn unconfirmed_addresses(db: &Db, place: &Place, contact_id: &str) -> Result<Vec<String>, Error> {
    addresses(db, place, contact_id, false).await
}

pub async fn code_addresses(db: &Db, place: &Place, contact_id: &str) -> Result<Vec<String>, Error> {
    let mut own = confirmed_addresses(db, place, contact_id).await?;
    if chat_made(db, place, contact_id, None).await? {
        if own.is_empty() {
            own = unconfirmed_addresses(db, place, contact_id).await?;
            if own.len() > 1 {
                let typed = one(
                    db,
                    "SELECT lower(t.email) AS email FROM activity_log_lines l JOIN live_chat_visitors t ON t.sub_account_id = l.sub_account_id AND t.account_id = l.account_id
                        AND l.after -> 'handles' @> jsonb_build_array(jsonb_build_object('channel', 'live-chat', 'value', t.handle))
                      WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.record_kind = 'contact' AND l.record_id = $3 AND l.before IS NULL",
                    &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
                )
                .await?;
                own.retain(|a| typed.as_ref().is_some_and(|t| t.value("email") == a.as_str()));
            }
        }
        own.retain(|a| a.contains('@'));
    }
    Ok(own)
}

async fn addresses(db: &Db, place: &Place, contact_id: &str, confirmed: bool) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT v.value FROM contact_values v JOIN contacts c ON c.sub_account_id = v.sub_account_id AND c.account_id = v.account_id AND c.id = v.contact_id
          WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.contact_id = $3 AND v.confirmed = $4 AND v.kind <> 'handle'
          ORDER BY coalesce(v.value IN (c.email, c.phone), false) DESC, v.kind, v.value",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), Param::from(confirmed)],
    )
    .await?;
    Ok(found.iter().map(|row| row.string("value")).collect())
}

pub async fn addresses_on_file(db: &Db, place: &Place, contact_id: &str) -> Result<Option<Vec<String>>, Error> {
    let found = rows(
        db,
        "SELECT ARRAY(SELECT CASE v.kind WHEN 'handle' THEN substr(v.value, strpos(v.value, ':') + 1) ELSE v.value END
                       FROM contact_values v WHERE v.sub_account_id = c.sub_account_id AND v.account_id = c.account_id AND v.contact_id = c.id) AS own
           FROM contacts c JOIN records r ON r.sub_account_id = c.sub_account_id AND r.account_id = c.account_id AND r.id = c.id
          WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.id = $3 AND c.erased_at IS NULL AND r.deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
    )
    .await?;
    Ok(found.first().map(|row| row.value("own").as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()))
}

pub async fn contact_holding(db: &Db, place: &Place, addresses: &[String]) -> Result<Option<String>, Error> {
    let found = rows(
        db,
        "SELECT v.contact_id::text AS id FROM contact_values v JOIN records r ON r.sub_account_id = v.sub_account_id AND r.account_id = v.account_id AND r.id = v.contact_id
          WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.value = ANY ($3::text[]) AND v.kind <> 'handle' AND r.deleted_at IS NULL
          ORDER BY array_position($3::text[], v.value), r.created_at, r.id LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(addresses)],
    )
    .await?;
    Ok(found.first().map(|row| row.string("id")))
}

pub async fn text_box_left_empty(ctx: &Ctx, db: &Db, place: &Place, asked: &Value, phone: &str, made: Option<&str>) -> Result<(), Error> {
    let (channel, purpose) = (asked["channel"].as_str().unwrap_or("sms"), asked["purpose"].as_str().unwrap_or(""));
    let number = normalise_phone(phone, Some(&phone_country(db, place).await?));
    let automatic = !["marketing", "informational:ad-tracking"].contains(&purpose) && PURPOSE.parse(&json!(purpose)).is_ok();
    let Some(number) = number.filter(|_| automatic && ["sms", "whatsapp"].contains(&channel)) else { return Ok(()) };
    if let Some(made) = made {
        let another = rows(
            db,
            "SELECT 1 FROM contact_values v JOIN records r ON r.sub_account_id = v.sub_account_id AND r.account_id = v.account_id AND r.id = v.contact_id
              WHERE v.sub_account_id = $1 AND v.account_id = $2 AND v.kind = 'phone' AND v.value = $3 AND v.contact_id <> $4 AND r.deleted_at IS NULL LIMIT 1",
            &[text(&place.sub_account_id), text(&place.account_id), text(&number), text(made)],
        )
        .await?;
        if !another.is_empty() {
            return Ok(());
        }
    }
    let left = json!({ "destination": { "phone": number }, "channel": channel, "purpose": purpose, "method": "box-left-empty", "note": asked["wording"] });
    ctx.tools().call("consent.withdraw", left).await?.into_result()?;
    Ok(())
}

pub struct BoxesLeft<'a> {
    pub email: Option<String>,
    pub phone: Option<String>,
    pub page: String,
    pub empty_counts: bool,
    pub made: Option<&'a str>,
}

pub async fn keep_consent_boxes(ctx: &Ctx, db: &Db, place: &Place, asked: &[&FormField], answers: &Map<String, Value>, left: &BoxesLeft<'_>) -> Result<Vec<(String, String)>, Error> {
    let mut unkept = Vec::new();
    for field in asked {
        let Some(consent) = field.consent.as_ref().filter(|_| field.kind == "consent") else { continue };
        if answers.get(&field.key) != Some(&Value::Bool(true)) {
            if let Some(phone) = left.phone.as_ref().filter(|_| left.empty_counts) {
                let box_ = json!({ "channel": consent.channel, "purpose": consent.purpose, "wording": consent.wording });
                text_box_left_empty(ctx, db, place, &box_, phone, left.made).await?;
            }
            continue;
        }
        let ads = consent.purpose == "informational:ad-tracking";
        let by_email = consent.channel == "email";
        let (channel, destination) = match (left.email.as_ref().filter(|_| ads || by_email), left.phone.as_ref().filter(|_| ads || !by_email)) {
            (Some(email), _) => ("email", json!({ "email": email })),
            (None, Some(phone)) => (if ads { "sms" } else { consent.channel.as_str() }, json!({ "phone": phone })),
            (None, None) => {
                unkept.push((field.key.clone(), format!("No {} was typed with it.", if by_email { "email address" } else { "phone number" })));
                continue;
            }
        };
        let mut evidence = json!({ "pageUrl": left.page });
        if consent.checked_by_default == Some(true) {
            evidence["startedTicked"] = json!(true);
        }
        let ask = json!({ "kind": "consent", "channel": channel, "purpose": consent.purpose, "source": "web-form", "wording": consent.wording, "destination": destination, "evidence": evidence });
        if let CallResult::Err(error) = ctx.tools().call("consent.record", ask).await? {
            unkept.push((field.key.clone(), error.message));
        }
    }
    Ok(unkept)
}

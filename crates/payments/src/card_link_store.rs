// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::params;
use madops_base::record::Place;
use madops_base::seams::payment_providers::{CardSetupConfirmed, CardSetupRequest, ConfirmCardSetupRequest, ProviderError};
use serde_json::{Value, json};

use crate::common::{RowPlace, db_of, invalid, log_row, page_expiry, page_links, provider_of, sql_one};
use crate::deps::Deps;
use crate::util::{b, get, ms_of, opt, st};

pub const CARD_LINK_KIND: &str = "payments.card-link";

pub async fn business_name(db: &Db, place: &Place) -> Result<String, Error> {
    let row = sql_one(db, "SELECT name FROM sub_accounts WHERE id = $1 AND account_id = $2", params![place.sub_account_id.as_str(), place.account_id.as_str()]).await?;
    Ok(row.and_then(|r| crate::util::s(&r, "name")).unwrap_or_default())
}

pub struct CardLinkAsked<'a> {
    pub contact_id: &'a str,
    pub account: &'a Value,
    pub agreement: Option<&'a str>,
    pub subscription: Option<(&'a str, &'a str)>,
    pub agreed: bool,
}

pub async fn make_card_link(ctx: &Ctx, deps: &Deps, place: &Place, link: CardLinkAsked<'_>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let agreement = match link.agreement {
        Some(a) => a.to_owned(),
        None => {
            let name = business_name(db, place).await?;
            format!("I agree that {} may charge this card for payments I agree to.", if name.is_empty() { "this business" } else { name.as_str() })
        }
    };
    let id = madops_base::ids::new_id();
    let provider = provider_of(deps, &st(link.account, "provider")).await?;
    let setup_id = match provider
        .start_card_setup(CardSetupRequest { provider_account_id: st(link.account, "provider_account_id"), customer: link.contact_id.to_owned(), idempotency_key: format!("card-link:{id}") })
        .await
    {
        Ok(setup) => setup.setup_id,
        Err(ProviderError::Refusal(refusal)) => return Err(invalid("paymentAccountId", format!("The provider cannot save a card there: {}", refusal.message)).into()),
        Err(ProviderError::Failed(error)) => return Err(error),
    };
    let expires = ms_of(&page_expiry(db).await?);
    let token = add_public_token(db, &NewPublicToken { kind: CARD_LINK_KIND.into(), value: None, expires_at: expires, uuid: false }).await?;
    let made = sql_one(
        db,
        "INSERT INTO payments.card_links (sub_account_id, account_id, id, contact_id, payment_account_id, provider_setup_id, token, agreement_text, subscription_id, subscription_change)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING expires_at",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            link.contact_id,
            st(link.account, "id"),
            setup_id.as_str(),
            token.as_str(),
            agreement.as_str(),
            opt(link.subscription.map(|(s, _)| s.to_owned())),
            opt(link.subscription.map(|(_, c)| c.to_owned()))
        ],
    )
    .await?
    .ok_or_else(|| Error::other("the card link was not added"))?;
    if link.agreed {
        agree_on_card_link(db, &token).await?;
    }
    log_row(ctx, "card-link", &RowPlace::from(place), &id, None).await?;
    let url = page_links(deps, place).await?.card(&token);
    Ok(json!({ "id": id, "url": url, "token": token, "expiresAt": get(&made, "expires_at"), "setupId": setup_id }))
}

pub async fn agree_on_card_link(db: &Db, token: &str) -> Result<(), Error> {
    let agreed = sql_one(db, "SELECT payments.card_link_agree($1) AS agreed", params![token]).await?;
    if !agreed.is_some_and(|a| b(&a, "agreed")) {
        return Err(Error::other("the card link took no agreement"));
    }
    Ok(())
}

pub async fn confirm_card_setup(deps: &Deps, account: &Value, setup_id: &str, card: &str, path: &str) -> Result<CardSetupConfirmed, Error> {
    let provider = provider_of(deps, &st(account, "provider")).await?;
    match provider.confirm_card_setup(ConfirmCardSetupRequest { provider_account_id: st(account, "provider_account_id"), setup_id: setup_id.to_owned(), card: card.to_owned() }).await {
        Ok(done) => Ok(done),
        Err(ProviderError::Refusal(refusal)) => Err(invalid(path, format!("The provider refused the card: {}", refusal.message)).into()),
        Err(ProviderError::Failed(error)) => Err(error),
    }
}

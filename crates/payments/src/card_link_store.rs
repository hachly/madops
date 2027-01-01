// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::stringify;
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::params;
use madops_base::record::Place;
use madops_base::seams::payment_providers::{ACCESS_REVOKED, CardFieldsRequest, CardSetup, CardSetupConfirmed, CardSetupRequest, ConfirmCardSetupRequest, FoundCharge, PaymentProvider, ProviderError};
use madops_base::tool::BoxFuture;
use serde_json::{Value, json};

use crate::common::{RowPlace, db_of, invalid, log_row, page_expiry, page_links, provider_error, provider_name, provider_of, sql_one};
use crate::deps::Deps;
use crate::ledger::provider_word;
use crate::util::{b, get, ms_of, opt, st};

pub const CARD_LINK_KIND: &str = "payments.card-link";

pub const BUSINESS_NAME_SQL: &str = "coalesce(nullif(t.invoicing->'business'->>'name', ''), s.name)";

pub async fn business_name(db: &Db, place: &Place) -> Result<String, Error> {
    let row = sql_one(
        db,
        &format!("SELECT {BUSINESS_NAME_SQL} AS name FROM public.sub_accounts s LEFT JOIN payments.settings t ON t.sub_account_id = s.id AND t.account_id = s.account_id WHERE s.id = $1 AND s.account_id = $2"),
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?;
    Ok(row.and_then(|r| crate::util::s(&r, "name")).unwrap_or_default())
}

pub struct CardLinkAsked<'a> {
    pub contact_id: &'a str,
    pub account: &'a Value,
    pub agreement: Option<&'a str>,
    pub subscription: Option<(&'a str, &'a str)>,
    pub agreed: bool,
    pub only_for: Option<Value>,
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
    let token = add_public_token(db, &NewPublicToken { kind: CARD_LINK_KIND.into(), value: None, expires_at: expires, plain: false }).await?;
    let made = sql_one(
        db,
        "INSERT INTO payments.card_links (sub_account_id, account_id, id, contact_id, payment_account_id, provider_setup_id, token, agreement_text, subscription_id, subscription_change, agreed)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::jsonb) RETURNING expires_at",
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
            opt(link.subscription.map(|(_, c)| c.to_owned())),
            opt(link.only_for.as_ref().map(stringify))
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

pub type CardAsk = (Arc<dyn PaymentProvider>, CardSetupRequest);
pub type ChargeAsk = (Arc<dyn PaymentProvider>, Value, Value);

pub async fn ask_for_page(ctx: &Ctx, card: Option<CardAsk>, charge: Option<ChargeAsk>) -> Result<(Option<(String, String)>, Option<FoundCharge>), Error> {
    if card.is_none() && charge.is_none() {
        return Ok((None, None));
    }
    let asked = card.clone();
    let work = move |_| -> BoxFuture<Result<Value, Error>> {
        Box::pin(async move {
            let setup = match asked {
                Some((provider, request)) => match provider.start_card_setup(request).await {
                    Err(error) if error.refusal().is_some_and(|r| r.code == ACCESS_REVOKED) => None,
                    setup => Some(setup.map_err(provider_error)?),
                },
                None => None,
            };
            let word = match charge {
                Some((provider, account, payment)) => provider_word(&provider, &account, &payment).await.ok().flatten(),
                None => None,
            };
            Ok(serde_json::to_value((setup, word))?)
        })
    };
    let answer = ctx.services.outside(Box::new(work), Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) })).await?;
    let (setup, word): (Option<CardSetup>, Option<FoundCharge>) = serde_json::from_value(answer)?;
    let fields = match (card, setup) {
        (Some((provider, request)), Some(setup)) => {
            let fields = provider.card_fields_or_refusal(CardFieldsRequest { provider_account_id: request.provider_account_id, setup_id: setup.setup_id }).map_err(provider_error)?;
            Some((fields.url, provider_name(provider.as_ref())))
        }
        _ => None,
    };
    Ok((fields, word))
}

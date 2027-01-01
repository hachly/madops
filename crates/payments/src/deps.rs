// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use madops_base::Platform;
use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::params;
use madops_base::record::FilePut;
use madops_base::seams::declared::brands::brands;
use madops_base::seams::declared::records::{FileMedia, file_media};
use madops_base::seams::payment_providers::{PaymentProvider, payment_providers_for_client_cards, payment_providers_for_payments};
use madops_base::shared::links::LinkHost;

pub struct SaleCharge {
    pub seller_account_id: String,
    pub payment_account_id: String,
    pub provider_payment_id: String,
    pub buyer_account_id: String,
    pub reference: String,
    pub amount_micros: i64,
    pub currency: String,
}

pub struct AccountPaymentAccount {
    pub provider: String,
    pub provider_account_id: String,
    pub ready: bool,
}

pub struct Deps {
    pub platform: Platform,
    pub pay_origin: String,
    pub held_ms: Mutex<f64>,
    pub looked: Mutex<HashMap<String, i64>>,
    pub readings: Mutex<HashMap<String, crate::standing::Turn>>,
    #[cfg(feature = "harness")]
    shapes: tokio::sync::OnceCell<Vec<Arc<dyn PaymentProvider>>>,
}

impl Deps {
    pub fn new(platform: &Platform) -> Self {
        Self {
            platform: platform.clone(),
            pay_origin: platform.env("MADOS_PAY_ORIGIN").unwrap_or("https://pay.mados.example").to_owned(),
            held_ms: Mutex::new(0.0),
            looked: Mutex::default(),
            readings: Mutex::default(),
            #[cfg(feature = "harness")]
            shapes: tokio::sync::OnceCell::new(),
        }
    }

    pub async fn providers(&self) -> Result<Vec<Arc<dyn PaymentProvider>>, Error> {
        #[cfg(feature = "harness")]
        if let Some(bridge) = madops_base::harness::bridge(&self.platform.seams) {
            let made = self
                .shapes
                .get_or_try_init(|| async move {
                    let answer = madops_base::seams::networks::bridge::call(bridge.as_ref(), "fakes/payment-providers/shapes", vec![]).await.map_err(|thrown| Error::other(thrown.message))?;
                    let shapes: Vec<madops_base::seams::payment_providers::bridged::ProviderShape> =
                        serde_json::from_value(answer).map_err(|e| Error::other(format!("fakes/payment-providers/shapes: the harness answered in another shape: {e}")))?;
                    Ok::<_, Error>(
                        shapes
                            .into_iter()
                            .map(|shape| crate::harness::provider(&self.platform, bridge.clone(), shape))
                            .chain(payment_providers_for_payments(&self.platform.seams).into_iter().filter(|p| p.id() == "stripe"))
                            .collect(),
                    )
                })
                .await?;
            return Ok(made.clone());
        }
        Ok(payment_providers_for_payments(&self.platform.seams))
    }

    pub async fn client_card_provider(&self, id: &str) -> Result<Option<Arc<dyn PaymentProvider>>, Error> {
        #[cfg(feature = "harness")]
        if madops_base::harness::bridge(&self.platform.seams).is_some() {
            return self.provider(id).await;
        }
        Ok(payment_providers_for_client_cards(&self.platform.seams).into_iter().rev().find(|p| p.id() == id))
    }

    pub async fn provider(&self, id: &str) -> Result<Option<Arc<dyn PaymentProvider>>, Error> {
        Ok(self.providers().await?.into_iter().rev().find(|p| p.id() == id))
    }

    pub async fn offered(&self) -> Result<Vec<Arc<dyn PaymentProvider>>, Error> {
        Ok(self.providers().await?.into_iter().filter(|p| p.offered() != Some(false)).collect())
    }

    pub fn link_host(&self) -> Option<Arc<dyn LinkHost>> {
        brands(&self.platform.seams).map(|b| b.link_host(true))
    }

    pub fn files(&self) -> Option<Arc<dyn FilePut>> {
        self.platform.seams.find::<dyn FilePut>()
    }

    pub fn media(&self) -> Option<Arc<dyn FileMedia>> {
        file_media(&self.platform.seams)
    }

    pub async fn selling_account(&self, account_id: &str, sub_account_id: &str) -> Result<Option<String>, Error> {
        match brands(&self.platform.seams) {
            Some(b) => b.payment_account(account_id, sub_account_id).await,
            None => Ok(None),
        }
    }

    pub async fn provider_account_of(&self, payment_account_id: &str) -> Result<Option<String>, Error> {
        let id = payment_account_id.to_owned();
        self.platform
            .database
            .system(|db| async move {
                let rows = db
                    .query("SELECT provider_account_id FROM payments.accounts WHERE id = $1 AND sub_account_id IS NULL AND deleted_at IS NULL AND status = 'ready'", params![id])
                    .await?;
                Ok(rows.first().and_then(|r| r.str("provider_account_id")))
            })
            .await
    }

    pub async fn account_payment_account(&self, account_id: &str, payment_account_id: &str, include_unavailable: bool) -> Result<Option<AccountPaymentAccount>, Error> {
        let (account, id) = (account_id.to_owned(), payment_account_id.to_owned());
        self.platform
            .database
            .system(|db| async move {
                let rows = db
                    .query(
                        "SELECT provider, provider_account_id, (deleted_at IS NULL AND status = 'ready') AS ready
           FROM payments.accounts WHERE account_id = $1 AND id = $2 AND sub_account_id IS NULL
            AND ($3 OR (deleted_at IS NULL AND status = 'ready'))",
                        params![account, id, include_unavailable],
                    )
                    .await?;
                Ok(rows.first().map(|r| AccountPaymentAccount { provider: r.string("provider"), provider_account_id: r.string("provider_account_id"), ready: r.bool("ready") == Some(true) }))
            })
            .await
    }

    pub async fn record_sale_charge(&self, c: SaleCharge) -> Result<(), Error> {
        self.platform
            .database
            .system(|db| async move {
                db.query(
                    "INSERT INTO payments.account_sale_charges (account_id, payment_account_id, provider_payment_id, buyer_account_id, reference, amount, currency)
         VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
                    params![c.seller_account_id, c.payment_account_id, c.provider_payment_id, c.buyer_account_id, c.reference, c.amount_micros.to_string(), c.currency],
                )
                .await?;
                Ok(())
            })
            .await
    }

    pub async fn sale_taken(&self, seller_account_id: &str, key: &str, provider_payment_id: &str) -> Result<(), Error> {
        let (a, b, c) = (seller_account_id.to_owned(), key.to_owned(), provider_payment_id.to_owned());
        self.platform
            .database
            .system(|db| async move {
                db.query(
                    "UPDATE payments.account_sales SET status = 'paid', provider_payment_id = $3, version = version + 1 WHERE account_id = $1 AND direction = 'sold' AND provider_payment_id = $2 AND status = 'pending'",
                    params![a, b, c],
                )
                .await?;
                Ok(())
            })
            .await
    }

    pub async fn sale_never_taken(&self, seller_account_id: &str, provider_payment_id: &str) -> Result<(), Error> {
        let (a, b) = (seller_account_id.to_owned(), provider_payment_id.to_owned());
        self.platform
            .database
            .system(|db| async move {
                db.query(
                    "UPDATE payments.account_sales SET status = 'failed', version = version + 1 WHERE account_id = $1 AND direction = 'sold' AND provider_payment_id = $2 AND status = 'pending'",
                    params![a, b],
                )
                .await?;
                Ok(())
            })
            .await
    }

    pub async fn sale_charge_failed(&self, seller_account_id: &str, payment_account_id: &str, provider_payment_id: &str) -> Result<bool, Error> {
        let (a, b, c) = (seller_account_id.to_owned(), payment_account_id.to_owned(), provider_payment_id.to_owned());
        self.platform
            .database
            .system(|db| async move {
                let rows = db
                    .query(
                        "SELECT 1 FROM payments.account_sale_charges c
           JOIN payments.account_sales s
             ON s.account_id = c.account_id AND s.counterparty_account_id = c.buyer_account_id AND s.direction = 'sold' AND s.reference = c.reference
          WHERE c.account_id = $1 AND c.payment_account_id = $2 AND c.provider_payment_id = $3 AND s.status = 'failed'",
                        params![a, b, c],
                    )
                    .await?;
                Ok(!rows.is_empty())
            })
            .await
    }
}

pub fn deps_in(seams: &madops_base::seams::Seams) -> Result<Arc<Deps>, Error> {
    seams.find::<Deps>().ok_or_else(|| Error::other("The payments module is not set up in this server."))
}

pub fn deps(ctx: &Ctx) -> Result<Arc<Deps>, Error> {
    deps_in(&ctx.services.seams())
}

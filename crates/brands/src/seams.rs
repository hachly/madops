// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::front::hosts::{BrandHostsSeam, PageHosts};
use madops_base::front::start::url_host;
use madops_base::identity::APP_HOST_ORDER;
use madops_base::seams::declared::brands::{Brands, SystemSender};
use madops_base::seams::networks::{ConfirmationAsk, SignInConfirmation, SignInRecipient};
use madops_base::shared::domain_name::UNSET_NEUTRAL_DOMAIN;
use madops_base::shared::js;
use madops_base::shared::links::{LinkHost, LinkPlace};
use madops_base::shared::product_name;
use madops_base::shared::system_emails::{SystemEmailOverrides, canonical_system_emails};

use crate::deps::{migrator, neutral_domain};
use crate::hosts::HostsWorker;
use crate::store::{neutral_host_for, system_sender};

fn app_hosts() -> String {
    format!(
        "b.id, b.name, s.neutral_host AS neutral,
              (SELECT d.host FROM brand_serving_domains d WHERE d.account_id = b.account_id AND d.brand_id = b.id AND d.purpose = 'app' AND d.status = 'verified' AND d.removed_at IS NULL LIMIT 1) AS app,
              (SELECT h.host FROM identity.hosts h WHERE h.account_id = b.account_id AND h.brand_id = b.id AND h.kind = 'app' AND h.removed_at IS NULL
                  AND EXISTS (SELECT 1 FROM identity.host_brand(h.host))
                ORDER BY EXISTS (SELECT 1 FROM brand_serving_domains d WHERE d.account_id = h.account_id AND d.brand_id = h.brand_id AND d.host = h.host
                    AND d.purpose = 'app' AND d.status = 'verified' AND d.removed_at IS NULL) DESC, {APP_HOST_ORDER}
                LIMIT 1) AS live"
    )
}

fn app_host_of(neutral_domain: &str, brand: &Row) -> String {
    brand.str("live").or_else(|| brand.str("app")).or_else(|| brand.str("neutral")).unwrap_or_else(|| neutral_host_for(neutral_domain, &brand.string("id"), &brand.string("name")))
}

pub struct BrandLinkHost {
    platform: Platform,
    neutral_domain: String,
}

impl BrandLinkHost {
    async fn find(&self, place: &LinkPlace) -> Result<Option<String>, Error> {
        let m = migrator(&self.platform).await?;
        let row = m
            .query_opt(
                "SELECT b.id, b.name, coalesce(CASE WHEN p.own_domains THEN s.link_host END, s.neutral_host) AS host FROM public.brands b
         JOIN brand_plan_access p ON p.account_id = b.account_id AND p.brand_id = b.id
         LEFT JOIN brand_settings s ON s.account_id = b.account_id AND s.brand_id = b.id AND s.deleted_at IS NULL
        WHERE b.account_id = $1
          AND CASE WHEN $2::uuid IS NOT NULL THEN b.id = (SELECT sa.brand_id FROM public.sub_accounts sa WHERE sa.id = $2 AND sa.account_id = $1)
                   WHEN $3::uuid IS NOT NULL THEN b.id = $3
                   ELSE b.is_default END",
                &[Param::from(place.account_id.as_str()), Param::from(place.sub_account_id.as_deref()), Param::from(place.brand_id.as_deref())],
            )
            .await?;
        Ok(row.map(|brand| brand.str("host").unwrap_or_else(|| neutral_host_for(&self.neutral_domain, &brand.string("id"), &brand.string("name")))))
    }
}

#[async_trait]
impl LinkHost for BrandLinkHost {
    async fn host(&self, place: &LinkPlace) -> Option<String> {
        match self.find(place).await {
            Ok(host) => host,
            Err(error) => {
                let error = madops_base::money::refuse(error).await;
                madops_base::front::log::report_error("brands.link-host", &error.to_string());
                None
            }
        }
    }
}

async fn app_host(m: &Db, neutral_domain: &str, account_id: &str, sub_account_id: Option<&str>, live_only: bool) -> Result<Option<String>, Error> {
    let sql = format!(
        "SELECT {}
         FROM public.brands b
         LEFT JOIN brand_settings s ON s.account_id = b.account_id AND s.brand_id = b.id AND s.deleted_at IS NULL
        WHERE b.account_id = $1
          AND CASE WHEN $2::uuid IS NOT NULL THEN b.id = (SELECT sa.brand_id FROM public.sub_accounts sa WHERE sa.id = $2 AND sa.account_id = $1)
                   ELSE b.is_default END",
        app_hosts()
    );
    let Some(brand) = m.query_opt(&sql, &[Param::from(account_id), Param::from(sub_account_id)]).await? else { return Ok(None) };
    Ok(if live_only { brand.str("live") } else { Some(app_host_of(neutral_domain, &brand)) })
}

pub async fn link_domain_app_host(platform: &Platform, host: &str) -> Result<Option<String>, Error> {
    let sql = format!(
        "SELECT {}
         FROM brand_serving_domains l
         JOIN public.brands b ON b.account_id = l.account_id AND b.id = l.brand_id
         LEFT JOIN brand_settings s ON s.account_id = b.account_id AND s.brand_id = b.id AND s.deleted_at IS NULL
        WHERE l.host = $1 AND l.purpose = 'links' AND l.status = 'verified' AND l.removed_at IS NULL",
        app_hosts()
    );
    let m = migrator(platform).await?;
    let found = m.query_opt(&sql, &[Param::from(host)]).await?;
    Ok(found.map(|brand| app_host_of(&neutral_domain(platform), &brand)))
}

async fn sign_in_recipient(platform: Platform, ask: ConfirmationAsk) -> Result<Option<SignInRecipient>, Error> {
    let host = match &ask.origin {
        None => None,
        Some(origin) => Some(url_host(origin).ok_or_else(|| Error::other("Invalid URL"))?),
    };
    let settings = platform.settings()?;
    let install: Vec<String> = settings.app_hosts.iter().chain(settings.signup_hosts.iter()).map(|h| js::to_lower(js::trim(h))).collect();
    if host.as_ref().is_some_and(|h| install.contains(h)) {
        return Ok(None);
    }
    let m = migrator(&platform).await?;
    let row = m
        .query_opt(
            "SELECT EXISTS (SELECT 1 FROM public.brand_settings s WHERE s.neutral_host = $3 AND s.deleted_at IS NULL) AS held,
              b.name AS product, sa.name AS sub_account, a.name AS account, u.name || ' (' || u.email || ')' AS started_by
         FROM (SELECT $1::uuid AS id) asked
         LEFT JOIN public.sub_accounts sa ON sa.id = asked.id
         LEFT JOIN public.accounts a ON a.id = sa.account_id
         LEFT JOIN public.brands b ON b.account_id = sa.account_id AND b.id = sa.brand_id
         LEFT JOIN public.users u ON u.account_id = sa.account_id AND u.id = $2::uuid",
            &[Param::from(ask.sub_account_id.as_str()), Param::from(ask.user_id.as_deref()), Param::from(host.as_deref())],
        )
        .await?;
    if row.as_ref().and_then(|r| r.bool("held")) == Some(true) {
        return Ok(None);
    }
    let text = |column: &str| row.as_ref().and_then(|r| r.str(column));
    Ok(Some(SignInRecipient {
        product: text("product").unwrap_or_else(|| product_name(None)),
        sub_account: text("sub_account").unwrap_or_else(|| "Unknown".to_owned()),
        account: text("account").unwrap_or_else(|| "Unknown".to_owned()),
        user: text("started_by"),
    }))
}

pub struct BrandsSeam {
    pub platform: Platform,
}

pub struct ApprovalLinks {
    pub platform: Platform,
}

#[async_trait]
impl madops_base::kit::ApprovalHost for ApprovalLinks {
    async fn app_host(&self, account_id: &str, sub_account_id: Option<&str>) -> Option<String> {
        match (BrandsSeam { platform: self.platform.clone() }).app_host(account_id, sub_account_id, true).await {
            Ok(host) => host,
            Err(error) => {
                madops_base::front::log::report_error("brands.approval-host", &error.to_string());
                None
            }
        }
    }
}

#[async_trait]
impl Brands for BrandsSeam {
    fn link_host(&self, install_neutral: bool) -> Arc<dyn LinkHost> {
        let neutral_domain = if install_neutral { neutral_domain(&self.platform) } else { UNSET_NEUTRAL_DOMAIN.to_owned() };
        Arc::new(BrandLinkHost { platform: self.platform.clone(), neutral_domain })
    }

    async fn sender(&self, account_id: &str, sub_account_id: Option<&str>, brand_id: Option<&str>, images: bool) -> Result<Option<SystemSender>, Error> {
        let neutral = neutral_domain(&self.platform);
        let m = migrator(&self.platform).await?;
        if !images {
            return system_sender(&m, &neutral, None, account_id, sub_account_id, brand_id).await;
        }
        let key = self.platform.key("brand-images")?;
        let origin = format!("https://images.{neutral}");
        system_sender(&m, &neutral, Some((&origin, &key)), account_id, sub_account_id, brand_id).await
    }

    async fn app_host(&self, account_id: &str, sub_account_id: Option<&str>, live_only: bool) -> Result<Option<String>, Error> {
        let neutral = if live_only { UNSET_NEUTRAL_DOMAIN.to_owned() } else { neutral_domain(&self.platform) };
        app_host(&migrator(&self.platform).await?, &neutral, account_id, sub_account_id, live_only).await
    }

    async fn payment_account(&self, account_id: &str, sub_account_id: &str) -> Result<Option<String>, Error> {
        let row = migrator(&self.platform)
            .await?
            .query_opt(
                "SELECT s.payment_account_id::text AS id FROM public.sub_accounts sa
         JOIN brand_settings s ON s.account_id = sa.account_id AND s.brand_id = sa.brand_id AND s.deleted_at IS NULL
        WHERE sa.id = $1 AND sa.account_id = $2",
                &[Param::from(sub_account_id), Param::from(account_id)],
            )
            .await?;
        Ok(row.and_then(|r| r.str("id")))
    }

    async fn system_emails(&self, account_id: &str, brand_id: &str) -> Result<SystemEmailOverrides, Error> {
        let row = migrator(&self.platform)
            .await?
            .query_opt(
                "SELECT s.system_emails FROM brand_settings s JOIN brand_plan_access p USING (account_id, brand_id)
        WHERE s.account_id = $1 AND s.brand_id = $2 AND s.deleted_at IS NULL AND p.full_branding",
                &[Param::from(account_id), Param::from(brand_id)],
            )
            .await?;
        Ok(canonical_system_emails(&row.map(|r| r.value("system_emails")).unwrap_or_default()))
    }

    fn sign_in_confirmation(&self) -> SignInConfirmation {
        let platform = self.platform.clone();
        Arc::new(move |ask| Box::pin(sign_in_recipient(platform.clone(), ask)))
    }
}

pub struct Pages {
    pub platform: Platform,
}

#[async_trait]
impl PageHosts for Pages {
    async fn app_host(&self, host: &str) -> Result<Option<String>, Error> {
        link_domain_app_host(&self.platform, host).await
    }
}

pub struct Hosts {
    pub worker: Arc<HostsWorker>,
}

#[async_trait]
impl BrandHostsSeam for Hosts {
    async fn pending(&self, host: &str) -> Result<bool, Error> {
        self.worker.pending(host).await
    }

    async fn wake(&self) -> Result<(), Error> {
        self.worker.run().await;
        Ok(())
    }
}

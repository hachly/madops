// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use madops_base_shared::links::LinkHost;
use madops_base_shared::system_emails::SystemEmailOverrides;
use serde::{Deserialize, Serialize};

use crate::networks::SignInConfirmation;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemSender {
    pub name: String,
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub logo_url: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<String>,
}

#[async_trait]
pub trait Brands: Send + Sync {
    fn link_host(&self, install_neutral: bool) -> Arc<dyn LinkHost>;
    async fn sender(&self, account_id: &str, sub_account_id: Option<&str>, brand_id: Option<&str>, images: bool) -> Result<Option<SystemSender>, Error>;
    async fn app_host(&self, account_id: &str, sub_account_id: Option<&str>, live_only: bool) -> Result<Option<String>, Error>;
    async fn payment_account(&self, account_id: &str, sub_account_id: &str) -> Result<Option<String>, Error>;
    async fn system_emails(&self, account_id: &str, brand_id: &str) -> Result<SystemEmailOverrides, Error>;
    fn sign_in_confirmation(&self) -> SignInConfirmation;
}

pub fn put_brands(seams: &Seams, brands: Arc<dyn Brands>) {
    seams.put::<dyn Brands>(brands);
}

pub fn brands(seams: &Seams) -> Option<Arc<dyn Brands>> {
    seams.find::<dyn Brands>()
}

pub fn require_brands(seams: &Seams) -> Result<Arc<dyn Brands>, Error> {
    brands(seams).ok_or_else(|| Error::other("No brands are registered: the brands crate provides them"))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortalDomain {
    pub account_id: String,
    pub brand_id: String,
    pub host: String,
    pub sub_account_id: String,
}

#[async_trait]
pub trait PortalDomains: Send + Sync {
    async fn list(&self) -> Result<Vec<PortalDomain>, Error>;
}

pub fn put_portal_domains(seams: &Seams, domains: Arc<dyn PortalDomains>) {
    seams.put::<dyn PortalDomains>(domains);
}

pub fn portal_domains(seams: &Seams) -> Option<Arc<dyn PortalDomains>> {
    seams.find::<dyn PortalDomains>()
}

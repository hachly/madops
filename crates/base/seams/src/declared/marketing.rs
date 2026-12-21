// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;

use crate::networks::MetaLeadNotice;

#[async_trait]
pub trait MetaLeadReceiver: Send + Sync {
    async fn receive(&self, notice: &MetaLeadNotice) -> Result<(), Error>;
}

pub fn put_meta_lead_receiver(seams: &Seams, receiver: Arc<dyn MetaLeadReceiver>) {
    seams.put::<dyn MetaLeadReceiver>(receiver);
}

pub fn meta_lead_receiver(seams: &Seams) -> Option<Arc<dyn MetaLeadReceiver>> {
    seams.find::<dyn MetaLeadReceiver>()
}

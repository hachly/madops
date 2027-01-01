// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::Database;
use madops_base::error::Error;
use madops_base::record::{Place, rows};
use madops_base::seams::declared::ai::AiHolds;
use madops_base::seams::declared::wallet::UnitsAsk;
use serde_json::Value;

use crate::agents::definition::read_definition;
use crate::agents::runtime::HELD_CALLS;
use crate::assistant::shapes::ASSISTANT_MAX_MODEL_CALLS;
use crate::gateway::{DEFAULT_TEXT_MODEL, VOICE_BLOCK_MINUTES};
use crate::state::Ai;
use crate::voice::parts::Models;

#[async_trait]
impl AiHolds for Ai {
    async fn first(&self, ctx: &Ctx, account_id: &str, sub_account_id: &str) -> Result<Vec<UnitsAsk>, Error> {
        let db = Database::borrow(&self.platform.database.migrator).await?;
        let place = Place { account_id: account_id.to_owned(), sub_account_id: sub_account_id.to_owned() };
        let live: Vec<Value> = rows(
            &db,
            "SELECT v.definition FROM ai_agents a
               JOIN ai_agent_versions v ON v.sub_account_id = a.sub_account_id AND v.account_id = a.account_id AND v.agent_id = a.id AND v.version = a.live_version
              WHERE a.sub_account_id = $1 AND a.account_id = $2 AND a.status = 'live' AND a.deleted_at IS NULL",
            madops_base::params![sub_account_id, account_id],
        )
        .await?
        .iter()
        .map(|r| read_definition(&r.value("definition"), DEFAULT_TEXT_MODEL))
        .collect();
        let own_key = self.gateway.own_key_pays(&db, &place).await?;
        drop(db);
        let mut holds = Vec::new();
        if !own_key {
            holds.push(self.gateway.turn_hold(ctx, None, ASSISTANT_MAX_MODEL_CALLS).await?);
            for def in &live {
                holds.push(self.gateway.turn_hold(ctx, def["model"].as_str(), HELD_CALLS).await?);
            }
        }
        for def in live.iter().filter(|def| def["voice"]["on"] == true) {
            holds.push(UnitsAsk { item: Models::for_call(ctx, self.rooms.as_deref(), &def["voice"]).await?.item, units: VOICE_BLOCK_MINUTES as f64 });
        }
        Ok(holds)
    }
}

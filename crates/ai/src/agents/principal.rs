// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::{Database, Param};
use madops_base::error::Error;
use madops_base::permission::{LiveAgent, Source};
use madops_base::shared::js::number;
use madops_base::tenant::{PrincipalKind, TenantContext};

use crate::agents::definition::agent_reach;
use crate::agents::store::ids_of;

pub const AGENT_OWN_TOOLS: [&str; 13] = [
    "conversations.send",
    "conversations.drafts.save",
    "ai.gateway.call",
    "live-ai-agents.turns.run",
    "live-ai-agents.tasks.run",
    "live-ai-agents.text.send",
    "live-ai-agents.handoff",
    "live-chat.details.save",
    "connectors.call",
    "live-ai-agents.voice.turn",
    "live-ai-agents.turns.check",
    "conversations.hearers.names",
    "workflows.tools.use",
];

static UUID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("pattern"));

pub struct LiveAgentSource {
    database: Database,
}

#[async_trait]
impl Source<LiveAgent> for LiveAgentSource {
    async fn find(&self, tenant: &TenantContext) -> Result<Option<LiveAgent>, Error> {
        if tenant.principal.kind != PrincipalKind::LiveAiAgent || !UUID.is_match(&tenant.principal.id) {
            return Ok(None);
        }
        let (account, id) = (tenant.account_id.clone(), tenant.principal.id.clone());
        let row = self
            .database
            .system(|db| async move {
                let found = db
                    .query(
                        "SELECT a.id, a.sub_account_id, a.permission_version::text,
                ARRAY(SELECT jsonb_array_elements_text(coalesce(v.definition, a.draft)->'tools')) AS tools,
                jsonb_array_length(coalesce(v.definition, a.draft)->'knowledgeBaseIds') AS knowledge
           FROM ai_agents a
           LEFT JOIN ai_agent_versions v ON v.sub_account_id = a.sub_account_id AND v.account_id = a.account_id AND v.agent_id = a.id AND v.version = a.live_version
          WHERE a.account_id = $1 AND a.id = $2 AND a.deleted_at IS NULL",
                        &[Param::from(account.as_str()), Param::from(id.as_str())],
                    )
                    .await?;
                Ok(found.into_iter().next())
            })
            .await?;
        let Some(row) = row else { return Ok(None) };
        let knowledge = row.value("knowledge").as_f64().unwrap_or(0.0);
        let mut tools: Vec<String> = Vec::new();
        for name in agent_reach(&ids_of(&row.value("tools")), knowledge > 0.0).into_iter().chain(AGENT_OWN_TOOLS.iter().map(|t| (*t).to_owned())) {
            if !tools.contains(&name) {
                tools.push(name);
            }
        }
        Ok(Some(LiveAgent { id: row.string("id"), sub_account_id: row.string("sub_account_id"), tools, permission_version: number(&row.string("permission_version")) as i64 }))
    }
}

pub fn provide(platform: &Platform) {
    platform.seams.put::<dyn Source<LiveAgent>>(Arc::new(LiveAgentSource { database: platform.database.clone() }));
}

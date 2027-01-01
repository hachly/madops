// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LiveAgent, Source } from '@mados/roles';
import type { TenantContext } from '@mados/tools';
import type { Pool } from 'pg';
import { agentReach } from './definition.ts';

export const AGENT_OWN_TOOLS = [
  'conversations.send',
  'conversations.drafts.save',
  'ai.gateway.call',
  'live-ai-agents.turns.run',
  'live-ai-agents.tasks.run',
  'live-ai-agents.text.send',
  'live-ai-agents.handoff',
  'live-chat.details.save',
  'connectors.call',
  'live-ai-agents.voice.turn',
] as const;

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function createLiveAgentSource(options: { migrator: Pool }): Source<LiveAgent> {
  return {
    async find(tenant: TenantContext) {
      if (tenant.principal.kind !== 'live-ai-agent' || !UUID.test(tenant.principal.id)) return null;
      const { rows } = await options.migrator.query<{ id: string; sub_account_id: string; permission_version: string; tools: string[] | null; knowledge: number }>(
        `SELECT a.id, a.sub_account_id, a.permission_version::text,
                ARRAY(SELECT jsonb_array_elements_text(coalesce(v.definition, a.draft)->'tools')) AS tools,
                jsonb_array_length(coalesce(v.definition, a.draft)->'knowledgeBaseIds') AS knowledge
           FROM ai_agents a
           LEFT JOIN ai_agent_versions v ON v.sub_account_id = a.sub_account_id AND v.account_id = a.account_id AND v.agent_id = a.id AND v.version = a.live_version
          WHERE a.account_id = $1 AND a.id = $2 AND a.deleted_at IS NULL`,
        [tenant.accountId, tenant.principal.id],
      );
      const row = rows[0];
      if (!row) return null;
      const tools = [...agentReach(row.tools ?? [], row.knowledge > 0), ...AGENT_OWN_TOOLS];
      return { id: row.id, subAccountId: row.sub_account_id, tools: [...new Set(tools)], permissionVersion: Number(row.permission_version) };
    },
  };
}

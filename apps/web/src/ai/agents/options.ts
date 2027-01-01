// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useToolQuery } from '../../api/api-context.tsx';
import type { ListedModel } from '../models.ts';
import type { LiveAgent } from '../types.ts';
import { catalogs, type MessageKey, type Translate } from '../../i18n/translator.ts';

export interface AgentOptions {
  tools: string[];
  standardFields: string[];
  opportunityFields: string[];
  settableOpportunityFields: string[];
  models: string[];
  modelChoices: ListedModel[];
  comesWith: { tool: string; with: string | null }[];
}

export function useAgentOptions(id?: string): AgentOptions | undefined {
  return useToolQuery('live-ai-agents.options', id ? { id } : {}).data;
}

export const TOOL_GROUPS = ['reply', 'book', 'contact', 'verify'] as const;
export type ToolGroup = (typeof TOOL_GROUPS)[number];

export function toolGroup(tool: string): ToolGroup {
  if (isCalendarTool(tool)) return 'book';
  if (tool.startsWith('live-ai-agents.')) return 'verify';
  if (tool.startsWith('conversations.') || tool.startsWith('knowledge-bases.')) return 'reply';
  return 'contact';
}

export const HAND_OFF = 'live-ai-agents.handoff';

export function handsOff({ handoff, instructions }: LiveAgent): boolean {
  return handoff.on ?? (handoff.userId !== null || handoff.agentIds.length > 0 || handoff.ticket != null || (instructions.flow?.off !== true && (instructions.flow?.steps ?? []).some((step) => step.kind === 'handoff')));
}

export function unasked(options: AgentOptions | undefined, tools: readonly string[], agent: LiveAgent): Map<string, string | null> {
  const knows = agent.knowledgeBaseIds.length > 0;
  const on = (options?.comesWith ?? []).filter(({ tool, with: by }) => (tool === HAND_OFF ? handsOff(agent) : by === null || (by === 'knowledge' ? knows : tools.includes(by))));
  return new Map([...on].reverse().map(({ tool, with: by }) => [tool, by]));
}

export function isCalendarTool(tool: string): boolean {
  return tool.startsWith('calendars.');
}

export function standardFieldWords(key: string, t: Translate): string {
  return known([`records.contact.field.${key}`, `ai.field.${key}`], t) ?? key;
}

export function opportunityFieldWords(key: string, t: Translate): string {
  return known([`records.opportunity.field.${key.replace(/Id$/, '')}`, `records.field.${key}`], t) ?? key;
}

function known(candidates: readonly string[], t: Translate): string | undefined {
  const found = candidates.find((candidate) => Object.hasOwn(catalogs.en, candidate));
  return found && t(found as MessageKey);
}

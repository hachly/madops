// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ModuleId } from '../menu.ts';
import type { ToolName } from './tools.generated.ts';

export const linkTools = { objects: 'custom-objects.list', media: 'media.files.list', marketplace: 'marketplace.apps.list' } as const;

export const moduleTools: Readonly<Partial<Record<ModuleId, ToolName>>> = {
  conversations: 'conversations.list',
  calendars: 'calendars.list',
  tasks: 'tasks.list',
  contacts: 'contacts.list',
  companies: 'companies.list',
  opportunities: 'opportunities.list',
  marketing: 'campaigns.list',
  sites: 'sites.projects.list',
  memberships: 'memberships.courses.list',
  reputation: 'reviews.list',
  automation: 'workflows.list',
  'ai-agents': 'live-ai-agents.list',
  payments: 'payments.invoices.list',
  reporting: 'dashboards.list',
};

const PAGE_READS: readonly ToolName[] = [
  'pipelines.list', 'tasks.statuses.get', 'projects.list', 'custom-fields.list', 'records.smart-lists.list', 'records.link-labels.list',
  'reports.list', 'memberships.portal.get', 'onboarding-checklists.get', 'dashboards.get', 'calendars.bookings.list', 'calendars.blocks.list',
  'knowledge-bases.list', 'routines.list', 'ai.settings.get', 'sites.generations.list', 'payments.accounts.list',
  'payments.orders.list', 'users.list', 'settings.get', 'review-sources.list', 'social-accounts.list',
];

const SHELL_TOOLS: readonly string[] = [...new Set<string>([
  ...Object.values(moduleTools), ...Object.values(linkTools), ...PAGE_READS,
  'contacts.restore', 'companies.restore', 'menu.pins.set', 'menu.layouts.update', 'wallet.get', 'calls.list', 'clients.list',
  'tickets.list', 'help-articles.list', 'help-centre.get', 'affiliates.list', 'email-templates.list', 'assistant.messages.send',
  'opportunities.create', 'opportunities.import.start', 'pipelines.create', 'payments.invoices.create', 'sites.projects.create', 'email-campaigns.create',
  'calendars.create', 'calendars.bookings.create', 'calendars.bookings.export', 'knowledge-bases.create', 'help-articles.create',
  'activity-log.undo', 'opportunities.undo', 'conversations.response-report', 'phone-numbers.list',
])];
export function bootTools(): readonly string[] {
  return SHELL_TOOLS;
}

export const BOOT_INPUT = { tools: [...SHELL_TOOLS] };

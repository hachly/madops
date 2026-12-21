// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { bookingLines } from '../automation/calendars/calendar-layout.ts';
import { initialRange, PAGE, visibleAppointments } from '../automation/calendars/initial-range.ts';
import { campaignRange, localDay } from '../marketing/date-range.ts';
import { myOpenTasks } from '../crm/task-filter.ts';
import { weekStartHere } from '../i18n/device-clock.ts';
import { detailPath, softphone } from '../routes/screens.ts';
import type { Api } from './api-context.tsx';
import { cacheFor, FRESH_MS, ReadCache } from './read-cache.ts';
import { READ_TOOLS } from './reads.generated.ts';
import { readSession, type Session } from './session.ts';
import { BOOT_INPUT } from './shell-tools.ts';
import { createToolClient } from './tools.ts';
import type { ToolInput, ToolName, ToolOutput } from './tools.generated.ts';

function reader(session: Session, subAccountId: string | null, cache = cacheFor(session, subAccountId), may?: readonly string[]) {
  const tools = createToolClient({
    baseUrl: `${window.location.origin}/api`,
    session: () => session,
    subAccountId,
    renew: () => Promise.resolve(null),
  });
  return <N extends ToolName>(name: N, input: ToolInput<N>, after?: (data: ToolOutput<N>) => void) => {
    if (!READ_TOOLS.has(name) || (may && !may.includes(name))) return;
    cache.prepare(ReadCache.key(name, input), async () => {
      const data = await tools.call(name, input);
      after?.(data);
      return data;
    });
  };
}

function prepareView(page: string, read: ReturnType<typeof reader>, cache: ReadCache, userId: string, preferences?: { timeZone: string; firstDay: number }): void {
  if (page === 'contacts' || page === 'companies' || page === 'tasks' || page === 'opportunities') {
    const kind = page === 'contacts' ? 'contact' : page === 'companies' ? 'company' : page === 'tasks' ? 'task' : 'opportunity';
    if (page === 'contacts' || page === 'companies') read(page === 'contacts' ? 'contacts.list' : 'companies.list', { limit: 20 });
    if (page === 'tasks') {
      read('tasks.list', { filter: myOpenTasks(userId), limit: 20 });
      read('tasks.statuses.get', {});
      read('projects.list', {});
    }
    if (page === 'opportunities') read('pipelines.list', {});
    read('custom-fields.list', { kind });
    read('records.smart-lists.list', { kind });
    read('records.link-labels.list', {});
  }
  if (page === 'conversations' && !cache.get(ReadCache.key('conversations.screen', {}))) read('conversations.list', { filter: { status: 'open' }, limit: 50 });
  if (page === 'automation') read('workflows.list', { limit: 50, topLevel: true });
  if (page === 'calendars') read('calendars.list', {});
  if (page === 'home') {
    read('onboarding-checklists.get', {});
    read('dashboards.list', {});
    read('dashboards.get', { period: { preset: 'last-30-days' } });
  }
  if (page === 'payments') {
    read('payments.invoices.list', { limit: 50 });
    read('payments.accounts.list', {});
  }
  if (page === 'sites') {
    read('sites.projects.list', { limit: 100 });
    read('sites.generations.list', {});
  }
  if (page === 'ai-agents') {
    read('live-ai-agents.list', { limit: 200 });
    read('knowledge-bases.list', { limit: 200 });
    read('routines.list', {});
    read('ai.settings.get', {});
  }
  if (page === 'memberships') {
    read('memberships.courses.list', {});
    read('memberships.portal.get', {});
  }
  if (page === 'marketing') {
    const input = { key: 'general.time-zone' };
    const plan = (data: ToolOutput<'settings.get'>) => {
      if (!preferences) return;
      const zone = typeof data.value === 'string' && data.value !== '' ? data.value : preferences.timeZone;
      const today = localDay(new Date().toISOString(), zone);
      read('campaigns.list', campaignRange(today, 'month', preferences.firstDay, zone).period);
    };
    const saved = cache.get<ToolOutput<'settings.get'>>(ReadCache.key('settings.get', input));
    if (saved?.at && Date.now() - saved.at <= FRESH_MS) plan(saved.data);
    else read('settings.get', input, plan);
    read('social-accounts.list', {});
  }
  if (page === 'reputation') {
    read('settings.get', { key: 'general.time-zone' });
    read('review-sources.list', {});
  }
  if (page === 'media') read('media.files.list', { limit: 200, folderId: null });
  if (page === 'reporting') read('reports.list', {});
}

function prepareDetail(page: string, search: string, read: ReturnType<typeof reader>): void {
  const match = detailPath(page);
  if (!match) return;
  const { path, id } = match;
  if (path === 'conversations') {
    // conversations.get marks a thread read and must wait for the actual open.
    read('conversations.messages.list', { conversationId: id, limit: 200 });
    return;
  }
  if (path === 'automation/workflows') {
    read('session.get', { tools: ['workflows.update'] });
    read('workflows.get', { id });
    return;
  }
  if (path === 'calendars/appointments') {
    if (!search) read('calendars.bookings.get', { id });
    return;
  }
  const tool = path === 'tasks/projects' ? 'projects.get' : `${path}.get` as const;
  read(tool, { id });
}

export function prepareIntent(page: string, { cache, subAccountId, session }: Api, timeZone: string): void {
  const boot = cache.get<ToolOutput<'session.boot'>>(ReadCache.key('session.boot', BOOT_INPUT));
  if (!boot?.at || boot.data.session.subAccountId !== subAccountId) return;
  const read = reader(session, subAccountId, cache, boot.data.may);
  const firstDay = weekStartHere(boot.data.session.country);
  prepareView(page, read, cache, session.userId, { timeZone, firstDay });
  if (page === 'calendars') {
    const { view, ...range } = initialRange(timeZone, firstDay);
    read('calendars.bookings.list', { filter: 'all', view, ...range, expand: 'occurrences', limit: PAGE }, (data) => {
      if (data.cursor || data.bookings.length > 100 || window.location.pathname !== `/s/${subAccountId}/calendars`) return;
      const visible = visibleAppointments(data.bookings, range);
      if (!visible) return;
      if (visible.some((b) => b.userIds.length && bookingLines((Date.parse(b.end) - Date.parse(b.start)) / 60_000) > 3)) {
        read('users.list', { limit: 200 });
        read('users.list', { limit: 200, removed: true });
      }
      const ids = [...new Set(visible.filter((b) => !b.title?.trim()).map((b) => b.contactId))].sort();
      if (ids.length) read('contacts.list', { ids, count: false });
    });
    read('calendars.blocks.list', range);
  }
}

export function preparePage(session: Session, pathname: string, search: string): string | undefined {
  const match = /^\/s\/([^/]+)\/(.*)$/.exec(pathname);
  const sub = match?.[1];
  if (!sub) return;
  const workspace = session.subAccounts.find((item) => item.id === sub);
  if (!workspace || workspace.otherBrand) return;
  const page = match?.[2]?.replace(/\/$/, '');
  const cache = cacheFor(session, sub);
  const read = reader(session, sub, cache);
  const bootWorkspace = () => read('session.boot', BOOT_INPUT, (boot) => {
    if (boot.session.subAccountId !== sub || window.location.pathname !== pathname) return;
    if (boot.may.includes('calls.list')) softphone.prepare();
    if (page === 'home' && !search) {
      prepareView(page, reader(session, sub, cache, boot.may), cache, session.userId);
    }
  });
  if (workspace.otherBrand !== false) {
    reader(session, null)('session.boot', BOOT_INPUT, (boot) => {
      if (window.location.pathname !== pathname || readSession()?.token !== session.token) return;
      if (boot.session.subAccounts.some((item) => item.id === sub && item.otherBrand === false)) bootWorkspace();
    });
    return page;
  }
  bootWorkspace();
  if (page && page !== 'home' && !search) prepareView(page, read, cache, session.userId);
  if (page === 'opportunities/pipelines') read('pipelines.list', {});
  if (page) prepareDetail(page, search, read);
  reader(session, null)('session.boot', BOOT_INPUT);
  read('users.preferences.get', {});
  read('menu.layout.get', {});
  read('menu.pins.get', {});
  return page;
}

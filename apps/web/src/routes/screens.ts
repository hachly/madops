// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { UUID } from '../shared/record-path.ts';
import { deferred } from './deferred.ts';

export const loadShell = () => import('../shell/app-shell.tsx');

export const workflowEditor = () => import('../automation/workflows/editor-page.tsx');
export const appointmentPage = () => import('../automation/calendars/appointment-page.tsx');

export const softphone = deferred(async () => (await import('../messaging/phone/softphone.tsx')).Softphone);
export const homeDashboard = deferred(async () => (await import('../money/reporting/dashboard-part.tsx')).DashboardPart);
export const widgetGrid = deferred(async () => (await import('../money/reporting/arrange.tsx')).WidgetGrid);

const duplicates = () => import('../crm/duplicates.tsx');

export const screens = {
  home: () => {
    const screen = import('../account/home-page.tsx');
    homeDashboard.prepare();
    widgetGrid.prepare();
    return screen;
  },
  'ai-agents': () => import('../ai/list-page.tsx'),
  automation: () => import('../automation/workflows/list-page.tsx'),
  calendars: () => import('../automation/screens.ts'),
  'calendars/settings': () => import('../automation/calendars/settings.tsx'),
  contacts: () => import('../crm/contacts-pages.tsx'),
  companies: () => import('../crm/companies-pages.tsx'),
  'contacts/duplicates': duplicates,
  'companies/duplicates': duplicates,
  opportunities: () => import('../crm/opportunities-pages.tsx'),
  'opportunities/pipelines': () => import('../settings/pipelines.tsx'),
  tasks: () => import('../crm/tasks-pages.tsx'),
  marketing: () => import('../marketing/marketing-page.tsx'),
  reputation: () => import('../reputation/reputation-page.tsx'),
  conversations: () => import('../conversations/pages.tsx'),
  payments: () => import('../money/payments/payments-page.tsx'),
  reporting: () => import('../money/reporting/reporting-page.tsx'),
  media: () => import('../money/media/library.tsx'),
  memberships: () => import('../portal/memberships-page.tsx'),
  sites: () => import('../sites/projects/list-page.tsx'),
};

export function loadScreen(page: string): void {
  const match = detailPath(page);
  const load = match ? detailPages[match.path] : Object.hasOwn(screens, page) ? screens[page as keyof typeof screens] : undefined;
  if (load) void load().catch(() => undefined);
}

export const details = {
  contact: () => import('../crm/contact-page.tsx'),
  company: () => import('../crm/company-page.tsx'),
  opportunity: () => import('../crm/opportunity-page.tsx'),
  task: () => import('../crm/task-page.tsx'),
};

export function detailScreen(kind: string): (() => Promise<unknown>) | undefined {
  return Object.hasOwn(details, kind) ? details[kind as keyof typeof details] : undefined;
}

export const DESKTOP_CONTACT = '(min-width: 80rem)';
export const contactPanel = deferred(async () => (await import('../conversations/contact-panel.tsx')).ContactPanel);

export async function loadConversation() {
  const thread = import('../conversations/open.tsx');
  if (window.matchMedia(DESKTOP_CONTACT).matches) {
    await Promise.all([thread, contactPanel.read()]);
  }
  return thread;
}

const detailPages = {
  contacts: details.contact,
  companies: details.company,
  opportunities: details.opportunity,
  tasks: details.task,
  'tasks/projects': details.task,
  'automation/workflows': workflowEditor,
  'calendars/appointments': appointmentPage,
  conversations: () => Promise.all([screens.conversations(), loadConversation()]),
};

export function detailPath(page: string) {
  const slash = page.lastIndexOf('/');
  if (slash < 0) return undefined;
  const path = page.slice(0, slash);
  const id = page.slice(slash + 1);
  return Object.hasOwn(detailPages, path) && UUID.test(id) ? { path: path as keyof typeof detailPages, id } : undefined;
}

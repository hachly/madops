// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BarChart3, Calendar, CalendarSync, Clock, List, Settings, Workflow } from 'lucide-react';
import { lazyPart } from '../areas/lazy.ts';
import type { Area } from '../areas/types.ts';

export const area: Area = {
  settings: [
    { id: 'calendars', group: 'business', icon: Calendar, needsApi: true, tool: 'calendars.list', component: lazyPart(async () => (await import('./calendars/settings-links.tsx')).CalendarsSettingsLink), home: 'calendars/settings' },
    { id: 'calendar-sync', group: 'integrations', icon: CalendarSync, needsApi: true, tool: 'calendars.connections.list', component: lazyPart(async () => (await import('./calendars/settings-links.tsx')).CalendarSyncSettingsLink), home: 'calendars/settings?show=connections' },
    { id: 'send-windows', group: 'messaging', icon: Clock, needsApi: true, tool: 'workflows.send-windows.get', component: lazyPart(async () => (await import('./workflows/send-windows.tsx')).SendWindowsSection) },
  ],
  commands: [
    { id: 'workflows-list', path: 'automation', label: 'automation.tab.workflows', keywords: 'automation.tab.workflows.keywords', icon: Workflow },
    { id: 'workflows-overview', path: 'automation/overview', label: 'automation.tab.overview', keywords: 'automation.tab.overview.keywords', icon: BarChart3 },
    { id: 'workflows-settings', path: 'automation/settings', label: 'automation.tab.workflowSettings', keywords: 'automation.tab.workflowSettings.keywords', icon: Settings },
    { id: 'calendars-view', path: 'calendars', label: 'calendars.tab.view', keywords: 'calendars.tab.view.keywords', icon: Calendar },
    { id: 'calendars-list', path: 'calendars/list', label: 'calendars.tab.list', keywords: 'calendars.tab.list.keywords', icon: List },
    { id: 'calendars-settings', path: 'calendars/settings', label: 'calendars.tab.settings', keywords: 'calendars.tab.settings.keywords', icon: Settings },
  ],
};

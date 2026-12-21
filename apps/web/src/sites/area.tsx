// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ChartColumn, Code2 } from 'lucide-react';
import { lazyPart } from '../areas/lazy.ts';
import type { Area, AreaCommand } from '../areas/types.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { TYPE_ICONS } from './common.tsx';
import { LIST_TYPES } from './types.ts';

const typeCommands: AreaCommand[] = LIST_TYPES.map((type) => ({
  id: `sites-${type}`,
  path: type === 'chat-widget' ? 'sites/chat-widgets' : `sites?type=${type}`,
  label: `sites.types.${type}` as MessageKey,
  keywords: `sites.command.${type}.keywords` as MessageKey,
  icon: TYPE_ICONS[type],
}));


export const area: Area = {
  settings: [
    { id: 'external-tracking', group: 'integrations', icon: Code2, needsApi: true, tool: 'sites.tracking.settings.get', component: lazyPart(async () => (await import('./settings/tracking-section.tsx')).ExternalTrackingSection) },
    { id: 'site-analytics', group: 'business', icon: ChartColumn, needsApi: true, tool: 'sites.analytics.settings.get', component: lazyPart(async () => (await import('./settings/analytics-section.tsx')).SiteAnalyticsSection) },
  ],
  commands: typeCommands,
};

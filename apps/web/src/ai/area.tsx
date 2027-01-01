// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BarChart3, BookOpen, CalendarClock, KeyRound, Sparkles, SlidersHorizontal } from 'lucide-react';
import { lazyPart } from '../areas/lazy.ts';
import type { Area } from '../areas/types.ts';

export const area: Area = {
  settings: [
    { id: 'assistant', group: 'you', icon: Sparkles, needsApi: true, tool: 'assistant.projects.list', component: lazyPart(async () => (await import('./assistant/assistant-page.tsx')).AssistantSettingsSection) },
    { id: 'ai', group: 'business', icon: SlidersHorizontal, needsApi: true, tool: 'ai.settings.get', component: lazyPart(async () => (await import('./settings/ai-settings.tsx')).AiSettingsSection) },
    { id: 'ai-usage', group: 'business', icon: BarChart3, needsApi: true, tool: 'ai.usage.list', component: lazyPart(async () => (await import('./settings/usage.tsx')).AiUsageSection) },
    { id: 'ai-own-keys', group: 'integrations', icon: KeyRound, needsApi: true, tool: 'ai.settings.get', component: lazyPart(async () => (await import('./settings/ai-settings.tsx')).OwnKeysSection) },
  ],
  commands: [
    { id: 'ai-knowledge', path: 'ai-agents?type=knowledge', label: 'ai.command.knowledge', keywords: 'ai.command.knowledge.keywords', icon: BookOpen },
    { id: 'ai-routines', path: 'ai-agents?type=routine', label: 'ai.command.routines', keywords: 'ai.command.routines.keywords', icon: CalendarClock },
  ],
};

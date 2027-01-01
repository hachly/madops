// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Bug, FolderKanban, Hash, MessageCircleMore, NotebookText, SquareKanban, Tent, type LucideIcon } from 'lucide-react';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { MessageKey } from '../i18n/translator.ts';

interface Common {
  name: string;
  icon: LucideIcon;
}

export interface TypedApp extends Common {
  id: 'slack';
  chosen: { key: 'channels'; in: (typed: string) => string[] };
}

export interface MatchedApp extends Common {
  id: 'sentry';
  chosen: null;
}

export type PlaceKey = 'teams' | 'databases' | 'channels' | 'templates' | 'projects';

export interface PickedApp extends Common {
  id: 'linear' | 'notion' | 'discord' | 'asana' | 'basecamp';
  chosen: { in: null; kinds: readonly { key: PlaceKey; label: MessageKey; hint: MessageKey }[] };
  connectHint: MessageKey;
  workspace?: MessageKey;
  stillThere?: { title: MessageKey; description: MessageKey };
  shares?: { more: MessageKey; hint: MessageKey };
  reread?: { label: MessageKey; hint: MessageKey };
  missing?: MessageKey;
  onlyConnector?: MessageKey;
}

export type WorkApp = TypedApp | PickedApp | MatchedApp;

export const picksPlaces = (app: WorkApp): app is PickedApp => app.chosen?.in === null;

export function channelsOf(text: string): string[] {
  const names = text
    .split(/[\s,;]+/)
    .map((c) => c.trim().replace(/^#/, '').toLowerCase())
    .filter((c) => c !== '');
  return [...new Set(names)].map((c) => `#${c}`);
}

export const WORK_APPS: Readonly<Record<WorkApp['id'], WorkApp>> = {
  slack: { id: 'slack', name: 'Slack', icon: Hash, chosen: { key: 'channels', in: channelsOf } },
  sentry: { id: 'sentry', name: 'Sentry', icon: Bug, chosen: null },
  linear: { id: 'linear', name: 'Linear', icon: SquareKanban, chosen: { in: null, kinds: [{ key: 'teams', label: 'linear.places', hint: 'linear.chooseHint' }] }, connectHint: 'linear.connectHint' },
  notion: {
    id: 'notion',
    name: 'Notion',
    icon: NotebookText,
    chosen: { in: null, kinds: [{ key: 'databases', label: 'notion.places', hint: 'notion.chooseHint' }] },
    connectHint: 'notion.connectHint',
    shares: { more: 'notion.shareMore', hint: 'notion.noneOfferedHint' },
    missing: 'notion.missing',
    onlyConnector: 'notion.onlyConnector',
  },
  discord: {
    id: 'discord',
    name: 'Discord',
    icon: MessageCircleMore,
    chosen: { in: null, kinds: [{ key: 'channels', label: 'discord.places', hint: 'discord.chooseHint' }] },
    stillThere: { title: 'discord.stillThere', description: 'discord.stillThereDescription' },
    connectHint: 'discord.connectHint',
    reread: { label: 'discord.refreshChannels', hint: 'discord.noneOfferedHint' },
  },
  asana: {
    id: 'asana',
    name: 'Asana',
    icon: FolderKanban,
    chosen: {
      in: null,
      kinds: [
        { key: 'templates', label: 'workApp.templates', hint: 'asana.templatesHint' },
        { key: 'projects', label: 'workApp.projects', hint: 'asana.projectsHint' },
        { key: 'teams', label: 'workApp.teams', hint: 'asana.teamsHint' },
      ],
    },
    workspace: 'asana.workspace',
    connectHint: 'asana.connectHint',
    missing: 'asana.missing',
    onlyConnector: 'asana.onlyConnector',
  },
  basecamp: {
    id: 'basecamp',
    name: 'Basecamp',
    icon: Tent,
    chosen: {
      in: null,
      kinds: [
        { key: 'templates', label: 'workApp.templates', hint: 'basecamp.templatesHint' },
        { key: 'projects', label: 'workApp.projects', hint: 'basecamp.projectsHint' },
      ],
    },
    workspace: 'basecamp.workspace',
    connectHint: 'basecamp.connectHint',
    missing: 'basecamp.missing',
    onlyConnector: 'basecamp.onlyConnector',
    stillThere: { title: 'basecamp.stillThere', description: 'basecamp.stillThereDescription' },
  },
};

export type WorkAppRead = ToolOutput<`${WorkApp['id']}.connections.list`>;

const PLACE_KEYS: readonly PlaceKey[] = ['templates', 'projects', 'teams', 'databases', 'channels'];

export const placesOf = (connection: WorkAppRead['connections'][number]): string[] => PLACE_KEYS.flatMap((key) => (connection as Partial<Record<PlaceKey, string[]>>)[key] ?? []);

export const offered = (read: { available?: unknown; connections?: unknown }): boolean =>
  read.available !== false || (Array.isArray(read.connections) && read.connections.some((c: { status?: unknown }) => c.status !== 'disconnected'));

export const workApp = (id: string): WorkApp | null => Object.values(WORK_APPS).find((app) => app.id === id) ?? null;

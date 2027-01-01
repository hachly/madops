// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { MessageKey } from '../i18n/translator.ts';
import { brandMenuKeys, DEFAULT_GROUPS, DEFAULT_LAYOUT, menuLinks, moduleText, type ModuleId } from '../menu.ts';

type MenuEntry = NonNullable<(typeof brandMenuKeys)[number]['shows']>;

export function menuName(shows: MenuEntry): MessageKey {
  const link = menuLinks.find((l) => l.id === shows);
  if (link) return link.label;
  const group = DEFAULT_LAYOUT.find((e) => e.type === 'group' && e.items.length === 1 && e.items[0]?.key === shows);
  return (group?.type === 'group' ? DEFAULT_GROUPS[group.id]?.label : undefined) ?? moduleText(shows as ModuleId).name;
}

export function featureLabel(feature: string): MessageKey {
  const shows = brandMenuKeys.find((k) => k.key === feature)?.shows;
  return shows ? menuName(shows) : (`agency.feature.${feature}` as MessageKey);
}

const REPORT_READS: Readonly<Record<string, string>> = { appointments: 'calendars', calls: 'phone', conversations: 'conversations' };

export function featureReadAt(path: string): string | null {
  const [bare, query] = path.split('?');
  return (bare === 'reporting' && REPORT_READS[new URLSearchParams(query).get('view') ?? '']) || null;
}

export function featureAt(path: string): string | null {
  const [bare = '', query] = path.split('?');
  const [head = '', second] = bare.split('/');
  if (head === 'tasks' && (second === 'projects' || new URLSearchParams(query).get('view') === 'projects')) return 'projects';
  if (head === 'email-templates') return 'email';
  const shows = menuLinks.find((l) => l.path === head)?.id ?? head;
  return brandMenuKeys.find((k) => k.shows === shows)?.key ?? null;
}

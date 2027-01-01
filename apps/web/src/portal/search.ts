// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const SECTIONS = ['posts', 'channels', 'members', 'moderation', 'welcome', 'settings'] as const;

export type SectionId = (typeof SECTIONS)[number];

export interface CommunitySearch {
  section?: SectionId;
  channel?: string;
}

export function validateCommunitySearch(search: Record<string, unknown>): CommunitySearch {
  const { section, channel } = search;
  return {
    ...(typeof section === 'string' && (SECTIONS as readonly string[]).includes(section) ? { section: section as SectionId } : {}),
    ...(typeof channel === 'string' ? { channel } : {}),
  };
}

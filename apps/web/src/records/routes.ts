// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { RecordRoute } from './types.ts';

export const customRecordRoute = '/s/$subAccountId/objects/$recordId';

export const recordRoutes = {
  contact: '/s/$subAccountId/contacts/$recordId',
  company: '/s/$subAccountId/companies/$recordId',
  opportunity: '/s/$subAccountId/opportunities/$recordId',
  task: '/s/$subAccountId/tasks/$recordId',
  project: '/s/$subAccountId/tasks/projects/$recordId',
} as const satisfies Record<string, RecordRoute>;

export function routeOfKind(kind: string): RecordRoute | null {
  if (kind.startsWith('custom:')) return customRecordRoute;
  return Object.hasOwn(recordRoutes, kind) ? recordRoutes[kind as keyof typeof recordRoutes] : null;
}

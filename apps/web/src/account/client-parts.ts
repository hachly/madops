// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolOutput } from '../api/tools.generated.ts';
import type { ClientTab } from './search.ts';

export type ClientDetails = ToolOutput<'clients.get'>;

export const CLIENT_READS = ['clients.get', 'clients.list', 'account.home.get', 'session.get'] as const;

export const clientTabHref = (clientId: string, tab: ClientTab) => `/agency/sub-accounts/${clientId}${tab === 'details' ? '' : `?tab=${tab}`}`;

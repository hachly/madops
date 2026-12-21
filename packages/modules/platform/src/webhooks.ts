// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type SendProvider } from '@mados/engine';

export const WEBHOOK_TIMEOUT_MS = 15_000;

export function webhookProvider(fetch: (url: string, init: RequestInit) => Promise<Response>): SendProvider {
  return {
    timeoutMs: WEBHOOK_TIMEOUT_MS,
    retryWithoutReceipt: false,
    async send(request, options) {
      if (!options.mayWrite()) return { status: 'not_written' };
      try {
        const response = await fetch(request.to, {
          method: 'POST',
          headers: { 'content-type': 'application/json', ...(request.headers ?? {}) },
          body: request.body,
          signal: AbortSignal.timeout(options.timeoutMs),
        });
        if (response.ok) return { status: 'sent', providerId: String(response.status) };
        return { status: 'refused', reason: `The address answered ${response.status}.`, code: String(response.status) };
      } catch (error) {
        if (error instanceof Error && error.name === 'Refused') return { status: 'refused', reason: error.message };
        return { status: 'uncertain' };
      }
    },
    lookup: () => Promise.resolve({ unknown: true }),
  };
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import * as z from 'zod';
import { ToolError } from './errors.ts';

export const TurnstilePrompt = z.object({ siteKey: z.string(), action: z.enum(['signup', 'form_submit']), cData: z.string() });
type Prompt = z.infer<typeof TurnstilePrompt>;
export interface Turnstile {
  siteKey: string;
  verify(response: string, hostname: string, prompt: Prompt): Promise<boolean>;
}

export function createTurnstile(keys: { siteKey: string; secretKey: string }, fetcher: typeof fetch = fetch): Turnstile {
  return {
    siteKey: keys.siteKey,
    async verify(response, hostname, prompt) {
      const body = new URLSearchParams({ secret: keys.secretKey, response, idempotency_key: randomUUID() });
      for (let attempt = 0; attempt < 2; attempt++) {
        try {
          const reply = await fetcher('https://challenges.cloudflare.com/turnstile/v0/siteverify', {
            method: 'POST', body, redirect: 'error', signal: AbortSignal.timeout(4_000),
          });
          if (!reply.ok) {
            await reply.body?.cancel();
            if (reply.status >= 500 || reply.status === 429) continue;
            return false;
          }
          const result = await reply.json() as { success?: unknown; hostname?: unknown; action?: unknown; cdata?: unknown };
          return result.success === true && result.hostname === hostname && result.action === prompt.action && result.cdata === prompt.cData;
        } catch {
        }
      }
      throw new ToolError({ code: 'internal', message: 'The visitor check is unavailable. Try again in a moment.' });
    },
  };
}

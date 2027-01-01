// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { reportError } from '../log.ts';

const KEEP_MS = 600_000;
const RETRY_MS = 60_000;

export function listed<T>(what: string, read: (env: NodeJS.ProcessEnv, fetcher: typeof fetch) => Promise<T>): (env: NodeJS.ProcessEnv, fetcher: typeof fetch) => T | null {
  let last: T | null = null;
  let again = 0;
  return (env, fetcher) => {
    if (Date.now() >= again) {
      again = Date.now() + RETRY_MS;
      void read(env, fetcher).then(
        (found) => {
          last = found;
          again = Date.now() + KEEP_MS;
        },
        (error: unknown) => reportError(`reading ${what}`, error),
      );
    }
    return last;
  };
}

export async function askFor(url: string, headers: Record<string, string>, fetcher: typeof fetch): Promise<Record<string, unknown>> {
  const answer = await fetcher(url, { headers, signal: AbortSignal.timeout(8_000) });
  if (!answer.ok) throw new Error(`${new URL(url).host} answered ${answer.status}`);
  return (await answer.json()) as Record<string, unknown>;
}

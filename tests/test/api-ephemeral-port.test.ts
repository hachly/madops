// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { rustServerBinary } from '../src/rust-server.ts';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { expect, it } from 'vitest';
import { boot } from '../src/index.ts';

it('an API started on a kernel-assigned port reports the socket that serves its health check', async () => {
  const h = await boot();
  try {
    const child = spawn(rustServerBinary(), ['api'], {
      env: {
        ...process.env,
        PORT: '0',
        MADOS_ENVIRONMENT: 'local',
        MADOS_FIRST_RUN_AGENCY: '',
        MADOS_FIRST_OPERATOR_EMAIL: '',
        DATABASE_APP_URL: h.database.app,
        DATABASE_MIGRATOR_URL: h.database.migrator,
      },
      stdio: ['ignore', 'pipe', 'inherit'],
    });
    const stopped = once(child, 'close');
    const lines = createInterface({ input: child.stdout });
    const timeout = setTimeout(() => child.kill('SIGTERM'), 120_000);
    try {
      let listening = false;
      for await (const line of lines) {
        const event = JSON.parse(line) as { message?: string; port?: number };
        if (event.message !== 'listening') continue;
        listening = true;
        expect(event.port).toBeGreaterThan(0);
        const health = await fetch('http://127.0.0.1:' + event.port + '/health', { signal: AbortSignal.timeout(15_000) });
        expect(health.status).toBe(200);
        expect(await health.json()).toHaveProperty('version');
        break;
      }
      expect(listening).toBe(true);
    } finally {
      clearTimeout(timeout);
      lines.close();
      child.kill('SIGTERM');
      await stopped;
    }
  } finally { await h.close(); }
}, 180_000);

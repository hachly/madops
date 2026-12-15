// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Server } from 'node:http';
import pg from 'pg';
import { readConfig, type Role } from './config.ts';
import { compose, type Composition } from './compose.ts';
import { logAs, reportError } from './log.ts';
import { pageConnectSources, startHttp } from './http.ts';
import { rawInbound } from './raw-inbound.ts';
import { firstOperator } from './first-operator.ts';
import { firstRun } from './first-run.ts';
import { ensureInstall } from './install.ts';
import { inboundReplay } from './inbound-replay.ts';
import { migrate } from './migrate.ts';
import { checkOutside, gateGlobalFetch } from './outside.ts';
import { startWorker, type Worker } from './worker.ts';

const ROLES: readonly Role[] = ['api', 'worker', 'all', 'migrate'];

function log(message: string, fields: Record<string, unknown> = {}): void {
  console.log(JSON.stringify({ severity: 'INFO', message, ...fields }));
}

async function installHostMissing(migrator: string, host: string): Promise<boolean> {
  const client = new pg.Client({ connectionString: migrator, application_name: 'mados-migrate' });
  await client.connect();
  try {
    const { rowCount } = await client.query('SELECT 1 FROM identity.hosts WHERE host = $1 AND removed_at IS NULL', [host]);
    return rowCount === 0;
  } finally {
    await client.end();
  }
}

async function main(): Promise<void> {
  if (process.argv[2] === 'inbound-replay') {
    const composed = await compose(readConfig(process.env, 'api'));
    try {
      process.exitCode = await inboundReplay(composed, process.argv.slice(3));
    } finally {
      await composed.close();
    }
    return;
  }
  const role = process.argv[2] as Role | undefined;
  if (role === undefined || !ROLES.includes(role)) throw new Error(`usage: main.ts <${ROLES.join('|')}>`);
  logAs(role);
  const config = readConfig(process.env, role);
  const version = process.env['MADOS_VERSION'] ?? 'dev';
  const outside = process.env['K_SERVICE'] === undefined ? null : checkOutside({ log, ...(process.env['MADOS_OUTSIDE_CHECK_HOST'] ? { host: process.env['MADOS_OUTSIDE_CHECK_HOST'] } : {}) });
  if (outside !== null && role === 'api') gateGlobalFetch(outside);
  else await outside?.ready;

  if (role === 'migrate' || (process.env['MADOS_MIGRATE_ON_START'] === '1' && role !== 'worker')) {
    const started = Date.now();
    const report = await migrate(config);
    log('migrated', { ...report, ms: Date.now() - started, version });
    if (role === 'migrate') {
      const installHost = config.appHosts[0]?.trim().toLowerCase() ?? '';
      const hostMissing = installHost !== '' && (await installHostMissing(config.database.migrator, installHost));
      if (process.env['MADOS_FIRST_RUN_AGENCY'] || process.env['MADOS_FIRST_OPERATOR_EMAIL'] || hostMissing) {
        const composed = await compose({ ...config, role: 'api' });
        try {
          if (process.env['MADOS_FIRST_RUN_AGENCY']) log('first run', { outcome: await firstRun(composed) });
          if (process.env['MADOS_FIRST_OPERATOR_EMAIL']) log('first operator', await firstOperator(composed));
          if (hostMissing) {
            await ensureInstall(composed, installHost);
            log('install host', { host: installHost, outcome: 'answers' });
          }
        } finally {
          await composed.close();
        }
      }
      return;
    }
  }

  const started = Date.now();
  const composition: Composition = await compose(config, role === 'api' && outside !== null ? { outside } : {});
  log('composed', { role, tools: composition.registry.tools.length, ms: Date.now() - started, version });

  const runsWorker = role === 'worker' || role === 'all';
  const rawPool = new pg.Pool({ connectionString: config.database.migrator, max: 2, connectionTimeoutMillis: 1_000, statement_timeout: 5_000, application_name: `mados-${role}-raw-inbound` });
  rawPool.on('error', (error) => reportError('raw inbound pool', error));
  const worker: Worker | null = runsWorker ? await startWorker(composition) : null;
  const fixedHosts = new Set(
    [config.fileOrigin, config.payOrigin, config.linkOrigin, config.hookBase, config.env['MADOS_MEDIA_ORIGIN'], config.previewOrigin, config.env['MADOS_EDITOR_DOMAIN'] ? `https://${config.env['MADOS_EDITOR_DOMAIN']}` : undefined]
      .flatMap((origin) => (origin !== undefined && URL.canParse(origin) ? [new URL(origin).hostname.toLowerCase()] : [])),
  );
  const server: Server = await startHttp({
    mcpHost: config.mcpHost,
    mcpMovedFrom: config.mcpMovedFrom,
    turnstileSignupHosts: config.turnstile ? config.signupHosts : [],
    port: config.port,
    role,
    version,
    source: config.env['MADOS_SOURCE_URL']?.trim() || null,
    analytics: config.umami,
    connect: pageConnectSources(config.env, [config.fileOrigin, config.payOrigin, config.linkOrigin, config.hookBase, config.previewOrigin, config.env['MADOS_EDITOR_DOMAIN'] ? `https://${config.env['MADOS_EDITOR_DOMAIN']}` : undefined]),
    ...(role === 'worker'
      ? {}
      : { fetch: (request: Request) => composition.fetch(request), routed: (request: Request) => composition.routed(request), webHost: (host: string) => composition.webHost(host), pendingHost: (host: string) => composition.pendingHost(host), pageHost: (host: string) => composition.pageHost(host), keepRaw: rawInbound(rawPool, config.hookBase) }),
    webRoot: config.webRoot,
    database: composition.pools.app,
    ...(config.edge ? {} : { tlsAsk: { trustedProxies: config.trustedProxies, live: async (name: string) => fixedHosts.has(name) || (await composition.liveHost(name)) } }),
  });
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('The HTTP server has no TCP address');
  log('listening', { role, port: address.port, worker: runsWorker });

  let stopping = false;
  const stop = async (signal: string) => {
    if (stopping) return;
    stopping = true;
    log('stopping', { signal });
    await new Promise<void>((done) => {
      server.close(() => done());
      setTimeout(done, 8_000).unref();
    });
    try {
      await worker?.stop();
      await composition.close();
    } catch (error) {
      reportError('shutdown', error);
    }
    process.exit(0);
  };
  process.once('SIGTERM', () => void stop('SIGTERM'));
  process.once('SIGINT', () => void stop('SIGINT'));
}

main().catch((error: unknown) => {
  reportError('startup', error);
  process.exit(1);
});

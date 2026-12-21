// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { manifestOf } from '../drivers.ts';
import { boot, type Harness } from '../boot.ts';
import { fakesHandler } from './fakes-handler.ts';
import { serveLiveSocket } from '../fakes-live.ts';
import { baseName, databaseTarget, dropDatabase, serverUrl } from '../database.ts';
import { seedDemo, type DemoPart } from '../demo.ts';
import { historyClock, seedHistory, type HistorySummary } from '../history.ts';
import { buildSeededDatabase } from '../template.ts';
import { peerAddress, serve, worktreePort } from './serve.ts';

async function main(): Promise<void> {
  const server = serverUrl();
  const target = databaseTarget(`${baseName(server)}_e2eup`, server);
  await buildSeededDatabase(target, server);
  const apiPort = worktreePort('PORT_API', 40080);
  const built = process.argv.includes('--demo') && process.argv.includes('--built');
  const withHistory = process.argv.includes('--history');
  const h = await boot({ database: target, googleAds: true, engine: true, trust: { trustedProxies: ['127.0.0.1', '::1'], peerAddress }, records: { fileOrigin: `http://127.0.0.1:${apiPort}` }, ...(withHistory ? { now: historyClock() } : {}) });
  const close = async () => {
    await h.close();
    await dropDatabase(target, server);
  };
  try {
    await listen(h, target.name, apiPort, built, withHistory, close);
  } catch (error) {
    await close();
    throw error;
  }
}

async function listen(h: Harness, database: string, apiPort: number, built: boolean, withHistory: boolean, close: () => Promise<void>): Promise<void> {
  const fakesPort = worktreePort('PORT_FAKES', 40082);
  const fakes = await serve(fakesPort, fakesHandler(h));
  const api = await serve(apiPort, (request) => h.api.fetch(request));
  const stopLive = serveLiveSocket(built ? fakes : api, h.fakes.live);
  h.fakes.relay.serveAt(`http://127.0.0.1:${fakesPort}/relay`);
  for (const network of [h.fakes.facebook, h.fakes.instagram]) network.picturesAt(`http://127.0.0.1:${fakesPort}`);
  const history: HistorySummary | null = withHistory ? await seedHistory(h) : null;
  const demo: DemoPart[] | null = process.argv.includes('--demo') ? await seedDemo(h) : null;
  console.log(
    JSON.stringify({
      up: true,
      api: `http://127.0.0.1:${apiPort}`,
      fakes: `http://127.0.0.1:${fakesPort}`,
      database,
      hosts: Object.fromEntries(h.world.brands.map((brand) => [brand.name, brand.host])),
      tools: manifestOf(h.registry).commands.map((command) => command.tool),
      ...(history ? { history } : {}),
      ...(demo ? { demo } : {}),
    }),
  );
  const stop = async () => {
    stopLive();
    api.close();
    fakes.close();
    await close();
    process.exit(0);
  };
  process.once('SIGINT', () => void stop());
  process.once('SIGTERM', () => void stop());
}

main().catch((error: unknown) => {
  console.log(`ERROR env ${String((error as Error).message ?? error).replaceAll('\n', ' ')}`);
  process.exit(3);
});

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { parentPort } from 'node:worker_threads';
import net from 'node:net';
import tls from 'node:tls';
import dgram from 'node:dgram';

const refuse = (): never => {
  throw new Error('The render sandbox has no network.');
};
Object.assign(globalThis, { fetch: refuse });
Object.assign(net, { connect: refuse, createConnection: refuse });
Object.assign(net.Socket.prototype, { connect: refuse });
Object.assign(tls, { connect: refuse });
Object.assign(dgram, { createSocket: refuse });

const { htmlOf } = await import('./email-layout.ts');

parentPort?.on('message', (message: { id: number; source: string }) => {
  htmlOf(message.source).then(
    (result) => parentPort?.postMessage({ id: message.id, ok: true, result }),
    (error: unknown) => parentPort?.postMessage({ id: message.id, ok: false, message: error instanceof Error ? error.message : String(error) }),
  );
});
parentPort?.postMessage({ ready: true });

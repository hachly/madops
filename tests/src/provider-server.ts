// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import http from 'node:http';
import type { AddressInfo } from 'node:net';

export interface ProviderRequest {
  at: string;
  method: string;
  url: string;
  headers: Record<string, string>;
  body: string;
}

export type ProviderAnswer = Response | 'drop' | 'hang';

export interface ProviderServer {
  readonly url: string;
  readonly requests: ProviderRequest[];
  close(): Promise<void>;
}

export async function startProvider(handler: (request: Request) => ProviderAnswer | Promise<ProviderAnswer>): Promise<ProviderServer> {
  const requests: ProviderRequest[] = [];
  const failures: unknown[] = [];
  const server = http.createServer((incoming, outgoing) => {
    void (async () => {
      const chunks: Buffer[] = [];
      for await (const chunk of incoming) chunks.push(chunk as Buffer);
      const body = Buffer.concat(chunks);
      const headers = Object.fromEntries(Object.entries(incoming.headers).map(([name, value]) => [name, Array.isArray(value) ? value.join(', ') : (value ?? '')]));
      const method = incoming.method ?? 'GET';
      const target = `http://${headers['host'] ?? '127.0.0.1'}${incoming.url ?? '/'}`;
      requests.push({ at: new Date().toISOString(), method, url: target, headers, body: body.toString('utf8') });
      const answer = await handler(new Request(target, { method, headers, ...(body.length > 0 && method !== 'GET' && method !== 'HEAD' ? { body } : {}) }));
      if (answer === 'hang') return;
      if (answer === 'drop') {
        incoming.socket.destroy();
        return;
      }
      outgoing.writeHead(answer.status, Object.fromEntries(answer.headers));
      outgoing.end(Buffer.from(await answer.arrayBuffer()));
    })().catch((error: unknown) => {
      failures.push(error);
      incoming.socket.destroy();
    });
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    requests,
    async close() {
      server.closeAllConnections();
      await new Promise<void>((done) => server.close(() => done()));
      if (failures.length > 0) throw new AggregateError(failures, 'the test provider failed on a request');
    },
  };
}

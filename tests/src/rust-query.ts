// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { workerData, type MessagePort } from 'node:worker_threads';
import { request } from 'node:http';
import { text } from 'node:stream/consumers';

const { channel, port, ready } = workerData as { channel: MessagePort; port: number; ready: Int32Array };

function query(method: string, body: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const req = request({ host: '127.0.0.1', port, method: 'POST', path: `/__harness/${method}`, headers: { 'content-type': 'application/json' } }, (response) => {
      if (response.statusCode === 200) resolve(text(response));
      else {
        response.resume();
        reject(new Error(`Rust ${method} returned ${response.statusCode}`));
      }
    });
    req.on('error', reject);
    req.end(body);
  });
}

channel.on('message', ({ method, body }: { method: string; body: string }) => {
  void query(method, body).then(
    (result) => channel.postMessage({ result }),
    (error: unknown) => channel.postMessage({ error: String(error) }),
  ).finally(() => {
    Atomics.store(ready, 0, 1);
    Atomics.notify(ready, 0);
  });
});

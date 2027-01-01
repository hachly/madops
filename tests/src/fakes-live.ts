// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { IncomingMessage, Server } from 'node:http';
import type { Duplex } from 'node:stream';
import { LiveTokenRefused, type MemoryLive } from '@mados/live';
import { WebSocketServer, type WebSocket } from 'ws';

export const LIVE_SOCKET_PATH = '/connection/websocket';

const PING_SECONDS = 25;

interface Command {
  id?: number;
  connect?: { token?: string };
  subscribe?: { channel?: string; token?: string };
  unsubscribe?: { channel?: string };
}

function follow(socket: WebSocket, live: MemoryLive): void {
  let connectionToken: string | null = null;
  const following = new Map<string, () => void>();
  let offset = 0;
  const send = (reply: unknown) => {
    if (socket.readyState === socket.OPEN) socket.send(JSON.stringify(reply));
  };
  const refuse = (id: number | undefined, code: number, message: string) => {
    send({ ...(id === undefined ? {} : { id }), error: { code, message } });
    socket.close(3500, message);
  };
  const ping = setInterval(() => send({}), PING_SECONDS * 1000);
  ping.unref();
  socket.on('close', () => {
    clearInterval(ping);
    for (const stop of following.values()) stop();
    following.clear();
  });
  socket.on('message', (data, binary) => {
    if (binary) return refuse(undefined, 3501, 'bad request');
    const text = (Array.isArray(data) ? Buffer.concat(data) : Buffer.from(data as ArrayBuffer)).toString('utf8');
    void (async () => {
      for (const line of text.split('\n')) {
        if (!line.trim()) continue;
        let command: Command;
        try {
          command = JSON.parse(line) as Command;
        } catch {
          return refuse(undefined, 3501, 'bad request');
        }
        if (Object.keys(command).length === 0) continue;
        const id = command.id;
        if (command.connect) {
          if (typeof command.connect.token !== 'string' || command.connect.token === '') return refuse(id, 3500, 'invalid token');
          connectionToken = command.connect.token;
          send({ id, connect: { client: crypto.randomUUID(), version: '6.0.0-harness', ping: PING_SECONDS, pong: true } });
          continue;
        }
        if (connectionToken === null) return refuse(id, 3501, 'bad request');
        if (command.subscribe) {
          const feed = command.subscribe.channel;
          const feedToken = command.subscribe.token;
          if (typeof feed !== 'string' || typeof feedToken !== 'string') return refuse(id, 103, 'permission denied');
          if (following.has(feed)) {
            send({ id, error: { code: 105, message: 'already subscribed' } });
            continue;
          }
          let stop: () => void;
          try {
            stop = await live.subscribe({ connectionToken, feedToken, feed }, (notice) => {
              offset += 1;
              const data = notice.changes.length || notice.many.length || !notice.apart ? notice : { apart: notice.apart };
              send({ push: { channel: feed, pub: { data, offset } } });
            });
          } catch (error) {
            if (error instanceof LiveTokenRefused) return refuse(id, 103, 'permission denied');
            throw error;
          }
          following.set(feed, stop);
          send({ id, subscribe: { recoverable: true, epoch: 'harness', offset, positioned: true } });
          continue;
        }
        if (command.unsubscribe) {
          const channel = command.unsubscribe.channel ?? '';
          following.get(channel)?.();
          following.delete(channel);
          send({ id, unsubscribe: {} });
          continue;
        }
        send({ id, error: { code: 104, message: 'method not found' } });
      }
    })().catch(() => socket.close(3000, 'internal server error'));
  });
}

export function serveLiveSocket(server: Server, live: MemoryLive): () => void {
  const sockets = new WebSocketServer({ noServer: true });
  sockets.on('connection', (socket) => follow(socket, live));
  const upgrade = (request: IncomingMessage, stream: Duplex, head: Buffer) => {
    const path = new URL(request.url ?? '/', 'http://harness').pathname;
    if (path !== LIVE_SOCKET_PATH) {
      stream.end('HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n');
      return;
    }
    sockets.handleUpgrade(request, stream, head, (socket) => sockets.emit('connection', socket, request));
  };
  server.on('upgrade', upgrade);
  return () => {
    server.off('upgrade', upgrade);
    for (const socket of sockets.clients) socket.terminate();
    sockets.close();
  };
}

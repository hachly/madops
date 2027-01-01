// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface LiveTokens {
  url: string | null;
  feed: string;
  connectionToken: string;
  feedToken: string;
  expiresAt: string;
}

export interface LiveChange {
  kind: string;
  id: string;
  version: number;
  tombstone: boolean;
}

export interface LiveNotice {
  changes: LiveChange[];
  many: string[];
  apart?: LiveChange[];
}

export interface LiveOptions {
  tokens: () => Promise<LiveTokens>;
  onChange: (notice: LiveNotice | null) => void;
  onSubscribed?: () => void;
  socket?: (url: string) => WebSocket;
}

export function liveUrl(url: string | null, location: { protocol: string; host: string }): string {
  if (url) return url;
  return `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/connection/websocket`;
}

const BACKOFF = [1_000, 2_000, 5_000, 15_000];
const RENEW_EARLY_MS = 30_000;

export function followLive(options: LiveOptions): () => void {
  let stopped = false;
  let socket: WebSocket | null = null;
  let attempt = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let everConnected = false;

  const later = (ms: number, run: () => void) => {
    if (timer) clearTimeout(timer);
    timer = setTimeout(run, ms);
  };

  const retry = () => {
    if (stopped) return;
    const wait = BACKOFF[Math.min(attempt, BACKOFF.length - 1)] ?? 15_000;
    attempt += 1;
    later(wait, () => void connect());
  };

  const connect = async () => {
    if (stopped) return;
    let tokens: LiveTokens;
    try {
      tokens = await options.tokens();
    } catch {
      retry();
      return;
    }
    if (stopped) return;
    let ws: WebSocket;
    try {
      ws = options.socket ? options.socket(liveUrl(tokens.url, window.location)) : new WebSocket(liveUrl(tokens.url, window.location));
    } catch {
      retry();
      return;
    }
    socket = ws;
    let id = 0;
    let pong = false;
    ws.onopen = () => {
      const connect = { id: ++id, connect: { token: tokens.connectionToken, name: 'web' } };
      const subscribe = { id: ++id, subscribe: { channel: tokens.feed, token: tokens.feedToken } };
      ws.send(`${JSON.stringify(connect)}\n${JSON.stringify(subscribe)}`);
    };
    ws.onmessage = (event) => {
      if (typeof event.data !== 'string') return;
      for (const line of event.data.split('\n')) {
        if (!line.trim()) continue;
        let reply: Record<string, unknown>;
        try {
          reply = JSON.parse(line) as Record<string, unknown>;
        } catch {
          continue;
        }
        if (Object.keys(reply).length === 0) {
          if (pong) ws.send('{}');
          continue;
        }
        const connected = reply['connect'] as { pong?: boolean } | undefined;
        if (connected) pong = connected.pong === true;
        if (reply['subscribe'] !== undefined) {
          attempt = 0;
          if (everConnected) options.onChange(null);
          everConnected = true;
          options.onSubscribed?.();
          const renewIn = Date.parse(tokens.expiresAt) - Date.now() - RENEW_EARLY_MS;
          later(Math.max(renewIn, 5_000), () => {
            socket = null;
            ws.onclose = null;
            ws.close();
            void connect();
          });
        }
        if (reply['error'] !== undefined) {
          ws.close();
          continue;
        }
        const push = reply['push'] as { channel?: string; pub?: { data?: unknown } } | undefined;
        const data = push?.pub?.data as Partial<LiveNotice> | undefined;
        if (push?.channel === tokens.feed && data && (Array.isArray(data.changes) || Array.isArray(data.apart))) options.onChange({ changes: [], many: [], ...data });
      }
    };
    ws.onclose = () => {
      if (socket === ws) socket = null;
      retry();
    };
  };

  void connect();
  return () => {
    stopped = true;
    if (timer) clearTimeout(timer);
    if (socket) {
      socket.onclose = null;
      socket.close();
    }
  };
}

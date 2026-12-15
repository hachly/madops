// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool } from 'pg';

export const SCRIPT_FRAME_SANDBOX = 'allow-scripts allow-forms';

const MAX_HOSTS = 20;
const ANCESTORS_MS = 30_000;
const HOST = /^(\*\.)?[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*(:\d{1,5})?$/;
const BRAND_KEY = /^[0-9a-f]{32}$/;

export interface ScriptFramesOptions {
  domain?: string;
  scheme?: 'https' | 'http';
  devAncestors?: readonly string[];
}

export interface ScriptFrameHost {
  matches(host: string): boolean;
  fetch(request: Request): Promise<Response>;
  live(name: string): Promise<boolean>;
  frameUrl(brandId: string, hosts: readonly string[]): string;
}

export function frameHosts(hosts: readonly string[]): string[] {
  const out: string[] = [];
  for (const raw of hosts) {
    const host = raw.trim().toLowerCase().replace(/^[a-z][a-z0-9+.-]*:\/\//, '').replace(/[/?#].*$/, '').replace(/\.$/, '');
    if (HOST.test(host) && !out.includes(host)) out.push(host);
  }
  return out.slice(0, MAX_HOSTS);
}

export function scriptFramePolicy(hosts: readonly string[]): string {
  const listed = hosts.map((h) => `https://${h}`).join(' ');
  return [
    "default-src 'none'",
    `script-src 'unsafe-inline' ${listed}`.trim(),
    `connect-src ${listed || "'none'"}`,
    `img-src data: ${listed}`.trim(),
    `style-src 'unsafe-inline' ${listed}`.trim(),
    `font-src data: ${listed}`.trim(),
    `frame-src ${listed || "'none'"}`,
    "form-action 'none'",
    "base-uri 'none'",
  ].join('; ');
}

const BOOTSTRAP = `(() => {
  const app = window.parent.parent;
  let port = null;
  let n = 0;
  const waiting = new Map();
  const listeners = { context: [], click: [] };
  let now = null;
  const tell = (event, value) => listeners[event].forEach((f) => { try { f(value); } catch (e) { console.error(e); } });
  const send = (m) => { if (port) port.postMessage(m); };
  const take = (m) => {
    if (m.type === 'ping') send({ type: 'pong', at: m.at });
    else if (m.type === 'result') {
      const w = waiting.get(m.id);
      if (!w) return;
      waiting.delete(m.id);
      if (m.ok) w[0](m.result);
      else { const error = new Error(m.error && m.error.message); error.code = m.error && m.error.code; w[1](error); }
    } else if (m.type === 'context') { now = m.context; tell('context', now); }
    else if (m.type === 'click') tell('click', m.id);
    else if (m.type === 'run') { const s = document.createElement('script'); s.textContent = m.source; document.head.append(s); }
  };
  const connect = (e) => {
    if (port || e.source !== app || !e.data || e.data.type !== 'connect' || !e.ports || !e.ports[0]) return;
    port = e.ports[0];
    window.removeEventListener('message', connect);
    port.onmessage = (ev) => take(ev.data || {});
  };
  window.addEventListener('message', connect);
  const ask = (type, body) => new Promise((ok, no) => { const id = ++n; waiting.set(id, [ok, no]); send(Object.assign({ type, id }, body)); });
  window.madops = Object.freeze({
    tools: Object.freeze({ call: (name, input) => ask('tools.call', { name: String(name), input: input === undefined ? {} : input }) }),
    context: () => now,
    on: (event, f) => { if (listeners[event] && typeof f === 'function') listeners[event].push(f); },
    slots: Object.freeze({ add: (item) => ask('slots.add', { item }), remove: (id) => ask('slots.remove', { itemId: String(id) }) }),
    show: (how) => ask('frame.show', { how: String(how) }),
  });
  window.mados = window.madops;
  app.postMessage({ type: 'ready' }, '*');
})();`;

function innerDocument(hosts: readonly string[]): string {
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${scriptFramePolicy(hosts)}"><script>${BOOTSTRAP}</script></head><body></body></html>`;
}

export function scriptFrameDocument(hosts: readonly string[]): string {
  const inner = JSON.stringify(innerDocument(hosts)).replace(/</g, '\\u003c');
  const make = `(() => {
  const f = document.createElement('iframe');
  f.setAttribute('sandbox', '${SCRIPT_FRAME_SANDBOX}');
  f.setAttribute('referrerpolicy', 'no-referrer');
  f.setAttribute('title', 'script');
  let loads = 0;
  f.addEventListener('load', () => {
    loads += 1;
    if (loads > 1) { f.remove(); parent.postMessage({ type: 'gone' }, '*'); }
  });
  f.srcdoc = ${inner};
  document.body.append(f);
})();`;
  return `<!doctype html><html><head><meta charset="utf-8"><meta name="robots" content="noindex, nofollow"><style>html,body,iframe{margin:0;padding:0;border:0;width:100%;height:100%;display:block;overflow:hidden}</style></head><body><script>${make}</script></body></html>`;
}

const BASE_HEADERS = {
  'cache-control': 'no-store',
  'x-content-type-options': 'nosniff',
  'referrer-policy': 'no-referrer',
  'x-robots-tag': 'noindex, nofollow',
  'permissions-policy': 'camera=(), microphone=(), geolocation=(), payment=(), usb=()',
} as const;

const answer = (status: number, text: string, extra: Record<string, string> = {}) =>
  new Response(text, { status, headers: { ...BASE_HEADERS, 'content-type': 'text/plain; charset=utf-8', 'content-security-policy': "default-src 'none'; frame-ancestors 'none'", ...extra } });

const brandIdOf = (key: string) => `${key.slice(0, 8)}-${key.slice(8, 12)}-${key.slice(12, 16)}-${key.slice(16, 20)}-${key.slice(20)}`;

export function createScriptFrameHost(options: ScriptFramesOptions & { migrator: Pool; now: () => number }): ScriptFrameHost {
  const domain = (options.domain ?? 'scripts.mados.localhost').toLowerCase();
  const scheme = options.scheme ?? 'https';
  const suffix = `.${domain}`;
  const name = (host: string) => (host.toLowerCase().split(':')[0] ?? '').replace(/\.$/, '');
  const keyOf = (host: string): string | null => {
    const n = name(host);
    if (!n.endsWith(suffix)) return null;
    const key = n.slice(0, -suffix.length);
    return BRAND_KEY.test(key) ? key : null;
  };
  const kept = new Map<string, { at: number; hosts: string[] }>();
  async function appHosts(key: string): Promise<string[]> {
    const now = options.now();
    const hit = kept.get(key);
    if (hit && now - hit.at < ANCESTORS_MS) return hit.hosts;
    const { rows } = await options.migrator.query<{ host: string }>(
      `SELECT h.host FROM public.brands b
         JOIN identity.hosts h ON h.account_id = b.account_id AND h.brand_id = b.id AND h.kind = 'app' AND h.removed_at IS NULL
        WHERE b.id = $1::uuid
        ORDER BY h.host`,
      [brandIdOf(key)],
    );
    const hosts = rows.map((r) => r.host);
    if (kept.size > 10_000) kept.clear();
    kept.set(key, { at: now, hosts });
    return hosts;
  }
  return {
    matches: (host) => {
      const n = name(host);
      return n === domain || n.endsWith(suffix);
    },
    async live(host) {
      const key = keyOf(host);
      return key !== null && (await appHosts(key)).length > 0;
    },
    frameUrl(brandId, hosts) {
      const listed = frameHosts(hosts);
      return `${scheme}://${brandId.replace(/-/g, '').toLowerCase()}.${domain}/frame${listed.length > 0 ? `?hosts=${listed.join(',')}` : ''}`;
    },
    async fetch(request) {
      if (request.method !== 'GET' && request.method !== 'HEAD') return answer(405, 'Method not allowed.', { allow: 'GET, HEAD' });
      const url = new URL(request.url);
      const key = keyOf(url.host);
      if (key === null || url.pathname !== '/frame') return answer(404, 'Not found.');
      const listed = url.searchParams.get('hosts');
      const hosts = listed === null || listed === '' ? [] : listed.split(',');
      if (hosts.length > MAX_HOSTS || hosts.some((h) => !HOST.test(h))) return answer(400, 'The hosts are not valid.');
      const ancestors = (await appHosts(key)).map((h) => `${scheme}://${h}`);
      if (ancestors.length === 0) return answer(404, 'Not found.');
      const policy = [`sandbox ${SCRIPT_FRAME_SANDBOX}`, scriptFramePolicy(hosts), `frame-ancestors ${[...ancestors, ...(options.devAncestors ?? [])].join(' ')}`].join('; ');
      const body = scriptFrameDocument(hosts);
      return new Response(request.method === 'HEAD' ? null : body, {
        status: 200,
        headers: { ...BASE_HEADERS, 'content-type': 'text/html; charset=utf-8', 'content-security-policy': policy },
      });
    },
  };
}

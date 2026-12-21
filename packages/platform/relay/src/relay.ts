// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import {
  RELAY_CALL_PATH,
  RELAY_EVENT_PATH,
  RELAY_KEY_HEADER,
  RELAY_LIVE_WAIT_MS,
  callDigest,
  failureFrom,
  parseCall,
  signRelay,
  verifyRelay,
  type RelayAnswer,
  type RelayCall,
  type RelayCost,
  type RelayEvent,
  type Seam,
} from './protocol.ts';
import { createConnect, type ConnectOptions } from './connect.ts';
import { RelayRefusal } from './connector.ts';
import type { SeamHandles } from './protocol.ts';
import { FILES_SEAM, type RelayFileStore } from './files.ts';
import { SIGN_IN_SEAM, type HandleKeeper, type SignInBroker } from './sign-in.ts';

export interface RelayInstall {
  id: string;
  secrets: readonly string[];
}

export interface RelayAnswers {
  begin(installId: string, id: string, digest: string): Promise<'run' | 'running' | 'different' | RelayAnswer>;
  finish(installId: string, id: string, answer: RelayAnswer): Promise<void>;
  forget(installId: string, id: string): Promise<void>;
}

export function memoryAnswers(): RelayAnswers {
  const kept = new Map<string, { digest: string; answer: RelayAnswer | null }>();
  return {
    begin(installId, id, digest) {
      const key = `${installId}\n${id}`;
      const earlier = kept.get(key);
      if (earlier === undefined) kept.set(key, { digest, answer: null });
      return Promise.resolve(earlier === undefined ? 'run' : earlier.digest !== digest ? 'different' : (earlier.answer ?? 'running'));
    },
    finish(installId, id, answer) {
      const earlier = kept.get(`${installId}\n${id}`);
      if (earlier) earlier.answer = answer;
      return Promise.resolve();
    },
    forget(installId, id) {
      kept.delete(`${installId}\n${id}`);
      return Promise.resolve();
    },
  };
}

export interface ServedSeam {
  name: string;
  methods: readonly string[];
  target: object | ((install: RelayInstall) => object);
  open?: (method: string, answer: RelayAnswer) => boolean;
  identity?: (method: string, args: readonly unknown[]) => unknown;
  handles?: SeamHandles;
}

export function serve<T extends object>(seam: Seam<T>, target: T | ((install: RelayInstall) => T)): ServedSeam {
  return { name: seam.name, methods: seam.methods, target, ...(seam.open ? { open: seam.open } : {}), ...(seam.identity ? { identity: seam.identity } : {}), ...(seam.handles ? { handles: seam.handles } : {}) };
}

export interface InstallAddress {
  url: string;
  key: { id: string; secret: string };
}

export interface EventOptions {
  id?: string;
  live?: { fallback: () => Response };
}

export interface RelayOptions {
  installs: (keyId: string) => Promise<RelayInstall | null>;
  seams: readonly ServedSeam[];
  answers?: RelayAnswers;
  now?: () => number;
  onLiveFailure?: (install: InstallAddress, event: RelayEvent, why: string) => void;
  guard?: (install: RelayInstall, call: RelayCall) => Promise<{ status: 402 | 403 | 429; reason: string; code?: string } | null>;
  price?: (install: RelayInstall, call: RelayCall, value: unknown) => RelayCost | null;
  fetch?: (request: Request) => Promise<Response>;
  liveWaitMs?: number;
  connect?: ConnectOptions;
  signIn?: SignInBroker;
  handles?: HandleKeeper;
  files?: RelayFileStore;
}

export interface Relay {
  fetch(request: Request): Promise<Response>;
  event(install: InstallAddress, event: RelayEvent, options?: EventOptions): Promise<Response>;
}

function refusal(status: number, reason: string, code?: string): Response {
  return Response.json({ reason, ...(code === undefined ? {} : { code }) }, { status });
}

export function createRelay(options: RelayOptions): Relay {
  const now = options.now ?? Date.now;
  const answers = options.answers ?? memoryAnswers();
  const broker = options.signIn;
  const { files } = options;
  const seamOf = (name: string): ServedSeam | undefined =>
    broker && name === SIGN_IN_SEAM.name ? serve(SIGN_IN_SEAM, (install) => broker.port(install.id)) : files && name === FILES_SEAM.name ? serve(FILES_SEAM, (install) => files.port(install.id)) : options.seams.find((seam) => seam.name === name);
  const keeper = options.handles ?? broker;
  const connect = options.connect ? createConnect({ now, ...options.connect }) : null;

  return {
    async fetch(request) {
      const connecting = (await connect?.fetch(request)) ?? (await broker?.fetch(request)) ?? (await files?.fetch(request));
      if (connecting) return connecting;
      if (request.method !== 'POST' || !new URL(request.url).pathname.endsWith(RELAY_CALL_PATH)) return refusal(404, 'The relay takes calls at POST /v1/call.');
      const body = await request.text();
      const install = await options.installs(request.headers.get(RELAY_KEY_HEADER) ?? '');
      const id = install && verifyRelay(request.headers, body, install.secrets, now());
      if (!install || !id) return refusal(401, 'The relay key or the signature is not one the relay knows.', 'key');
      const call = parseCall(body);
      if (!call) return refusal(400, 'The body is not a relay call.');
      const seam = seamOf(call.seam);
      const target = seam === undefined ? undefined : typeof seam.target === 'function' ? (seam.target as (of: RelayInstall) => object)(install) : seam.target;
      const method = seam?.methods.includes(call.method) ? (target as Record<string, unknown> | undefined)?.[call.method] : undefined;
      if (!seam || target === undefined || typeof method !== 'function') return refusal(404, `The relay does not serve ${call.seam}.${call.method}.`);
      let args = call.args;
      if (seam.handles) {
        const forNetwork = typeof seam.handles.network === 'function' ? seam.handles.network(call.method, call.args) : seam.handles.network;
        const networks = typeof forNetwork === 'string' ? [forNetwork] : forNetwork;
        const kept = new Map<string, string>();
        const named = seam.handles.of(call.method, call.args);
        if (named.length === 0 && !seam.handles.free?.includes(call.method)) return refusal(403, 'This call names no connection made through this relay.');
        const account = seam.handles.account?.(call.method, call.args);
        for (const handle of named) {
          let owned = false;
          for (const network of networks) owned ||= (await keeper?.owns(install.id, { handle, network, ...(call.subAccountId === undefined ? {} : { subAccountId: call.subAccountId }), ...(account === undefined ? {} : { account }) })) === true;
          if (!owned) return refusal(403, `A connection this call names is not one this install made through this relay for ${networks[0] ?? 'its network'}.`);
          const token = await keeper?.token?.(install.id, handle);
          if (typeof token === 'string') kept.set(handle, token);
        }
        if (seam.handles.put && kept.size > 0) args = seam.handles.put(call.method, call.args, (handle) => kept.get(handle) ?? handle);
      }

      const earlier = await answers.begin(install.id, id, callDigest(call, seam.identity));
      if (earlier === 'different') return refusal(422, 'This id was used for a different call.');
      if (earlier === 'running') return refusal(409, 'An earlier call with this id has not finished.');
      if (earlier !== 'run') return Response.json(earlier);
      let refused;
      try {
        refused = await options.guard?.(install, call);
      } catch (error) {
        await answers.forget(install.id, id);
        throw error;
      }
      if (refused) {
        await answers.forget(install.id, id);
        return refusal(refused.status, refused.reason, refused.code ?? (refused.status === 402 ? 'balance' : undefined));
      }
      let answer: RelayAnswer;
      try {
        const value: unknown = await (method as (...given: unknown[]) => unknown).apply(target, args);
        answer = { ok: true, value: value === undefined ? null : value, cost: options.price?.(install, call, value) ?? null };
      } catch (error) {
        if (error instanceof RelayRefusal) {
          await answers.forget(install.id, id);
          return refusal(error.status, error.message, error.code);
        }
        answer = { ok: false, error: failureFrom(error) };
      }
      if (seam.open?.(call.method, answer)) await answers.forget(install.id, id);
      else await answers.finish(install.id, id, answer);
      return Response.json(answer);
    },

    async event(install, event, eventOptions = {}) {
      const send = options.fetch;
      if (!send) throw new Error('the relay was given no fetch to reach installs with');
      const body = JSON.stringify(event);
      const post = (signal?: AbortSignal) =>
        send(new Request(`${install.url.replace(/\/+$/, '')}${RELAY_EVENT_PATH}`, { method: 'POST', headers: signRelay(install.key, eventOptions.id ?? randomUUID(), now(), body), body, ...(signal ? { signal } : {}) }));
      const live = eventOptions.live;
      if (!live) return post();
      const wait = new AbortController();
      const timer = setTimeout(() => wait.abort(), options.liveWaitMs ?? RELAY_LIVE_WAIT_MS);
      try {
        const answered = await Promise.race([post(wait.signal).catch(() => null), new Promise<null>((resolve) => wait.signal.addEventListener('abort', () => resolve(null), { once: true }))]);
        if (answered?.ok) return answered;
        options.onLiveFailure?.(install, event, answered === null ? 'no answer in time' : `answered ${answered.status}`);
        return live.fallback();
      } finally {
        clearTimeout(timer);
      }
    },
  };
}

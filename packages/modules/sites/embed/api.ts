// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { textDirection } from '@mados/shared/text-direction';

export type Answer<T> = { ok: true; data: T } | { ok: false; code: string; message: string; field: string | null; fields?: string[]; retryAfterSeconds: number | null };

export function ownScript(attribute: string): { key: string; base: string } | null {
  const me = document.currentScript;
  if (!(me instanceof HTMLScriptElement)) return null;
  const key = me.getAttribute(attribute);
  if (key === null || key === '') return null;
  try {
    return { key, base: new URL(me.src).origin };
  } catch {
    return null;
  }
}

export function stored(name: string): string | null {
  try {
    return localStorage.getItem(name);
  } catch {
    return null;
  }
}

export function store(name: string, value: string | null): void {
  try {
    if (value === null) localStorage.removeItem(name);
    else localStorage.setItem(name, value);
  } catch {
  }
}

const REFERRAL = /^[A-Za-z0-9_-]{22,64}$/;

function arrivedBy(): string | null {
  const ref = new URL(location.href).searchParams.get('ref');
  return ref !== null && REFERRAL.test(ref) ? ref : null;
}

export function keepReferral(key: string, allowed: boolean): void {
  const ref = arrivedBy();
  if (!allowed) store(`ps-ref:${key}`, null);
  else if (ref !== null) store(`ps-ref:${key}`, JSON.stringify({ ref, clickedAt: new Date().toISOString() }));
}

export function referralOf(key: string): { ref: string; clickedAt?: string } | null {
  const ref = arrivedBy();
  if (ref !== null) return { ref };
  try {
    return JSON.parse(stored(`ps-ref:${key}`) ?? 'null') as { ref: string; clickedAt: string } | null;
  } catch {
    return null;
  }
}

export const CAMPAIGN = /^(utm_\w+|gclid|fbclid|msclkid|ttclid)$/;
const ARRIVAL_KEPT_MS = 90 * 86_400_000;

type Arrival = { query: [string, string][]; referrer: string; at: number };

function arrival(): Arrival {
  const outside = document.referrer !== '' && new URL(document.referrer).host !== location.host;
  return { query: [...new URLSearchParams(location.search)].filter(([name]) => CAMPAIGN.test(name)), referrer: outside ? document.referrer : '', at: Date.now() };
}

const led = (from: Arrival) => from.query.length > 0 || from.referrer !== '';

export function keepArrival(key: string, allowed: boolean): void {
  const now = arrival();
  if (!allowed) store(`ps-from:${key}`, null);
  else if (led(now)) store(`ps-from:${key}`, JSON.stringify(now));
}

export const tellable = (url: string) => url.replace(/^(https?:\/\/[^/]+\/watch)\/(?:CQ0KIAkN)?[0-9a-f]{32}(?:[\w-]{43}){1,2}(?=\/?(?:[?#]|$))/, '$1').slice(0, 2000);

export function cameFrom(key: string): { page: string; referrer?: string } {
  let from = arrival();
  try {
    const kept = JSON.parse(stored(`ps-from:${key}`) ?? 'null') as Arrival | null;
    if (!led(from) && kept !== null && Date.now() - kept.at < ARRIVAL_KEPT_MS) from = kept;
  } catch {
  }
  const page = new URL(location.pathname, location.origin);
  const split = new URLSearchParams(location.search).get('ps-split');
  if (split !== null) page.searchParams.set('ps-split', split);
  for (const [name, value] of from.query) page.searchParams.set(name, value);
  const referral = referralOf(key);
  if (referral !== null) page.searchParams.set('ref', referral.ref);
  return { page: tellable(page.href), ...(from.referrer === '' ? {} : { referrer: from.referrer.slice(0, 2000) }) };
}

let spoken: { language: string; words: Record<string, string> } = { language: '', words: {} };

export function speak(answer: { language?: unknown; words?: unknown }): void {
  if (typeof answer.language === 'string' && answer.words !== null && typeof answer.words === 'object') spoken = { language: answer.language, words: answer.words as Record<string, string> };
}

export const spokenIn = () => spoken.language;

export const spokenAs = (): { lang?: string; dir?: string } => (spoken.language === '' ? {} : { lang: spoken.language, dir: textDirection(spoken.language) });

const filled = (text: string, values: Record<string, string | number>) => text.replace(/\{(\w+)\}/g, (whole, name: string) => String(values[name] ?? whole));

export const canSay = (english: string) => spoken.language === '' || english in spoken.words;

export const say = (english: string, values: Record<string, string | number> = {}) => filled(spoken.words[english] ?? english, values);

export function sayCount(count: number, one: string, many: string): string {
  if (spoken.language === '') return filled(count === 1 ? one : many, { count });
  const formed = spoken.words[`${many}|${new Intl.PluralRules(spoken.language).select(count)}`];
  return formed === undefined || (count !== 1 && !formed.includes('{count}')) ? say(many, { count }) : filled(formed, { count });
}

export function inPageLanguage(): string {
  const language = document.documentElement.lang;
  return language === '' || /^en\b/i.test(language) ? '' : `&lang=${encodeURIComponent(language)}`;
}

export async function keyInfo(base: string, key: string): Promise<{ api: string; design: unknown; chat: unknown } | null> {
  try {
    const response = await fetch(`${base}/_ps/api?key=${encodeURIComponent(key)}${inPageLanguage()}`);
    if (!response.ok) return null;
    const body = (await response.json()) as { api?: unknown; design?: unknown; chat?: unknown; language?: unknown; words?: unknown };
    speak(body);
    return typeof body.api === 'string' ? { api: body.api, design: body.design, chat: body.chat } : null;
  } catch {
    return null;
  }
}

export async function apiOf(base: string, key: string): Promise<string | null> {
  return (await keyInfo(base, key))?.api ?? null;
}

const operationId = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, '0')).join('');

export function visitorCaller(api: string, sessionName: string, options: { keep?: () => boolean } = {}) {
  const keep = options.keep ?? (() => true);
  let session = keep() ? stored(sessionName) : null;
  const unanswered = new Map<string, string>();
  return async function call<T>(tool: string, input: Record<string, string | number | boolean | object | undefined>, options: { read?: boolean; keepalive?: boolean } = {}): Promise<Answer<T>> {
    const path = `${api}/${tool.split('.').join('/')}`;
    const headers: Record<string, string> = {};
    if (session !== null) headers['Visitor-Session'] = session;
    const sent = JSON.stringify(input);
    const asked = `${tool} ${sent}`;
    let response: Response;
    try {
      if (options.read === true) {
        const query = new URLSearchParams();
        for (const [name, value] of Object.entries(input)) if (value !== undefined) query.set(name, typeof value === 'object' ? JSON.stringify(value) : String(value));
        response = await fetch(`${path}?${query.toString()}`, { headers });
      } else {
        headers['content-type'] = 'application/json';
        const id = unanswered.get(asked) ?? operationId();
        unanswered.set(asked, id);
        headers['Operation-Id'] = id;
        response = await fetch(path, { method: 'POST', headers, body: sent, keepalive: options.keepalive === true });
      }
    } catch {
      return { ok: false, code: 'offline', message: say('Could not reach us. Check your connection.'), field: null, retryAfterSeconds: null };
    }
    const given = response.headers.get('Visitor-Session');
    if (given !== null) session = given;
    if (!keep()) store(sessionName, null);
    else if (session !== null && stored(sessionName) !== session) store(sessionName, session);
    let body: { data?: T; error?: { code?: string; message?: string; fields?: { path?: unknown; message?: string }[]; retryAfterSeconds?: number } };
    try {
      body = (await response.json()) as typeof body;
    } catch {
      body = {};
    }
    if (body.data !== undefined || (body.error?.code !== undefined && body.error.code !== 'operation_in_progress')) unanswered.delete(asked);
    if (response.ok && body.data !== undefined) return { ok: true, data: body.data };
    const error = body.error ?? {};
    const first = error.fields?.[0];
    return {
      ok: false,
      code: error.code ?? 'internal',
      message: first?.message ?? error.message ?? say('Something went wrong. Try again in a moment.'),
      field: first === undefined ? null : String(first.path),
      fields: (error.fields ?? []).map((field) => String(field.path)),
      retryAfterSeconds: typeof error.retryAfterSeconds === 'number' ? error.retryAfterSeconds : null,
    };
  };
}

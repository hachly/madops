// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface EventProps {
  'sign-up.viewed': { plan: string; cycle: 'monthly' | 'yearly' };
  'sign-up.social-chosen': { provider: 'google' | 'microsoft' | 'apple' };
  'sign-up.step': { step: 'identity' | 'code' | 'in-use' | 'plan' | 'card' | 'name'; plan: string };
  'sign-up.card-entered': { plan: string };
  'sign-up.account-created': { plan: string; cycle: 'monthly' | 'yearly'; trial: boolean };
  'sign-up.found-us': { choice: string };
  'sign-up.failed': { plan: string; step: 'card' | 'price' | 'check' | 'form' | 'in-use' };
  'checklist-step.opened': { step: string };
  'checklist-step.completed': { step: string };
  'wallet-top-up.opened': { wallet: 'account' | 'sub-account' };
  'wallet-top-up.completed': { wallet: 'account' | 'sub-account' };
  'numbers.searched': { country: string; type: string; found: number };
  'number.bought': { country: string; type: string };
  'a2p-brand.started': Record<string, never>;
  'a2p-brand.submitted': { type: string };
  'calendar.created': { kind: string };
  'booking-page.published': Record<string, never>;
  'message.sent': { channel: string };
  'workflow.published': { from: 'editor' | 'list' };
  'contacts-import.started': Record<string, never>;
  'contacts-import.completed': { rows: number };
}
export type AnalyticsEvent = keyof EventProps;

interface RouterLike {
  readonly state: { readonly matches: readonly { readonly routeId: string; readonly params: object; readonly status?: string }[] };
  subscribe(event: 'onResolved', listener: () => void): () => void;
}

export type KnownNames = Readonly<Record<string, (value: string) => boolean>>;

const STAFF = ['/s/:sub', '/agency', '/sign-up', '/first-run'];
const VALUE = /^(?:[a-z0-9][a-z0-9-]{0,39}|[A-Z]{2})$/;
const KEY = /^[a-z][a-zA-Z0-9]{0,29}$/;

export function shapeOf(routeId: string, params: object, known: KnownNames = {}): string {
  const values = params as Readonly<Record<string, unknown>>;
  const segments = routeId
    .split('/')
    .filter((part) => part !== '' && !part.startsWith('_'))
    .map((part) => {
      if (!part.startsWith('$')) return part;
      const name = part.slice(1);
      if (name === '') return ':rest';
      const value = values[name];
      if (typeof value === 'string' && known[name]?.(value) === true) return value;
      if (name === 'subAccountId') return ':sub';
      return name === 'id' || name.endsWith('Id') ? ':id' : `:${name}`;
    });
  return `/${segments.join('/')}`;
}

export function pageOf(routeId: string, params: object, known: KnownNames = {}): string | null {
  const page = shapeOf(routeId, params, known);
  return STAFF.some((prefix) => page === prefix || page.startsWith(`${prefix}/`)) ? page : null;
}

export function clean(data: unknown): Record<string, string | number | boolean> {
  const out: Record<string, string | number | boolean> = {};
  if (data === null || typeof data !== 'object') return out;
  for (const [key, value] of Object.entries(data as Record<string, unknown>)) {
    if (!KEY.test(key)) continue;
    if (typeof value === 'boolean' || (typeof value === 'number' && Number.isFinite(value))) out[key] = value;
    else if (typeof value === 'string' && VALUE.test(value)) out[key] = value;
  }
  return out;
}

let page: () => string | null = () => null;
let collect: ((name: AnalyticsEvent | null, data?: Record<string, string | number | boolean>) => void) | null = null;

function trackingRefused(): boolean {
  const nav = navigator as Navigator & { globalPrivacyControl?: boolean; msDoNotTrack?: string };
  const dnt = nav.doNotTrack ?? (window as Window & { doNotTrack?: string }).doNotTrack ?? nav.msDoNotTrack;
  return dnt === '1' || dnt === 'yes' || nav.globalPrivacyControl === true;
}

export function startAnalytics(router: RouterLike, known: KnownNames): void {
  const origin = document.querySelector<HTMLMetaElement>('meta[name="analytics-origin"]')?.content ?? '';
  const website = document.querySelector<HTMLMetaElement>('meta[name="analytics-website"]')?.content ?? '';
  if (!/^https:\/\/[a-z0-9.-]+$/.test(origin) || !/^[0-9a-f-]{36}$/.test(website) || trackingRefused()) return;
  page = () => {
    const matches = router.state.matches;
    const match = matches.at(-1);
    if (match === undefined || matches.some((m) => m.status !== undefined && m.status !== 'success')) return null;
    return pageOf(match.routeId, match.params, known);
  };
  const endpoint = `${origin}/api/send`;
  const screen = `${window.screen.width}x${window.screen.height}`;
  collect = (name, data) => {
    const url = page();
    if (url === null) return;
    const payload = { website, screen, language: navigator.language, hostname: 'app', url, ...(name === null ? {} : { name, data: data ?? {} }) };
    void fetch(endpoint, {
      method: 'POST',
      mode: 'no-cors',
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
      keepalive: true,
      headers: { 'content-type': 'text/plain' },
      body: JSON.stringify({ type: 'event', payload }),
    }).catch(() => undefined);
  };
  let last: string | null = null;
  router.subscribe('onResolved', () => {
    const url = page();
    if (url === last) return;
    last = url;
    if (url !== null) collect?.(null);
  });
}

export function track<E extends AnalyticsEvent>(event: E, ...[props]: Record<string, never> extends EventProps[E] ? [EventProps[E]?] : [EventProps[E]]): void {
  collect?.(event, clean(props));
}

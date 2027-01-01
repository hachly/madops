// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { CAMPAIGN, apiOf, cameFrom, keepArrival, keepReferral, ownScript, referralOf, store, stored, tellable, visitorCaller } from './api.ts';

const SECRET = /pass|pwd|card|cc-?(num|csc|exp)|cvv|cvc|iban|account|routing|ssn|security|secret|token|pin\b/i;

const FRAMES = 'iframe.ps-form, iframe.ps-calendar';

type Call = [string, unknown[]];
type Methods = { track(name: unknown, properties?: unknown): void; identify(person: unknown): void; consent(choice: unknown): void };
type Tracker = Methods;
type Global = Partial<Methods> & { q?: Call[]; trackers?: Tracker[] };

const warn = (message: string) => {
  if (typeof console !== 'undefined') console.warn(`[tracking] ${message}`);
};

function eventKey(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

function flat(properties: unknown): Record<string, string | number | boolean | null> {
  const out: Record<string, string | number | boolean | null> = {};
  if (properties === null || typeof properties !== 'object' || Array.isArray(properties)) return out;
  for (const [key, value] of Object.entries(properties as Record<string, unknown>)) {
    if (value === null || typeof value === 'string' || typeof value === 'boolean' || (typeof value === 'number' && Number.isFinite(value))) out[key] = value;
    else warn(`the property ${key} is left out: a property is text, a number, true, false or null.`);
  }
  return out;
}

async function start(): Promise<void> {
  const script = ownScript('data-site-key');
  if (script === null) return;
  const { key, base } = script;
  const capture = document.currentScript?.getAttribute('data-capture') !== 'off';
  const marked = window as unknown as { __psTrack?: Record<string, true> };
  if (marked.__psTrack?.[key]) return;
  marked.__psTrack = { ...marked.__psTrack, [key]: true };
  const global = ((window as unknown as { pst?: Global }).pst ??= {});
  const queued: Call[] = global.q ?? [];
  global.q = [];
  const tracker: Tracker = {
    track: (...args) => void queued.push(['track', args]),
    identify: (...args) => void queued.push(['identify', args]),
    consent: (...args) => void queued.push(['consent', args]),
  };
  const trackers = (global.trackers ??= []);
  trackers.push(tracker);
  global.track = (name, properties) => trackers.forEach((t) => t.track(name, properties));
  global.identify = (person) => trackers.forEach((t) => t.identify(person));
  global.consent = (choice) => trackers.forEach((t) => t.consent(choice));

  const api = await apiOf(base, key);
  if (api === null) return;
  const TOKEN = `ps-track:${key}`;
  const CHOICE = key.startsWith('trk_') ? `ps-track-choice:${key}` : `ps-consent:${key}`;
  const call = visitorCaller(api, `ps-track-session:${key}`, { keep: () => stored(TOKEN) !== null });
  const device = () => stored(CHOICE) ?? stored(TOKEN);
  let chain: Promise<void> = Promise.resolve();
  const then = (work: () => Promise<void>) => {
    chain = chain.then(work).catch(() => undefined);
  };

  let referred = false;
  const refer = (email: unknown) => {
    const referral = referralOf(key);
    if (referred || referral === null || typeof email !== 'string' || email.trim() === '') return;
    referred = true;
    void call('sites.referrals.record', { siteKey: key, ...referral, email: email.trim() }, { keepalive: true }).then((answer) => {
      if (answer.ok) store(`ps-ref:${key}`, null);
      else referred = false;
    });
  };
  window.addEventListener('message', (event) => {
    const data = event.data as { type?: unknown; person?: { email?: unknown } | null } | null;
    const frame = Array.from(document.querySelectorAll('iframe')).find((f) => f.contentWindow === event.source);
    if (frame === undefined) return;
    if (data?.type === 'ps-person') refer(data.person?.email);
    else if (data?.type === 'ps-height') tellForm(frame);
  });
  const tellForm = (frame: HTMLIFrameElement) => {
    const visitor = own && frame.matches(FRAMES) ? device() : null;
    frame.contentWindow?.postMessage({ type: 'ps-from', ...cameFrom(key), ...(visitor === null ? {} : { visitor }) }, new URL(frame.src).origin);
  };
  const tellForms = () => document.querySelectorAll<HTMLIFrameElement>(FRAMES).forEach(tellForm);
  window.addEventListener('ps-choice', tellForms);
  document.addEventListener(
    'click',
    (event) => {
      const link = event.target instanceof Element ? event.target.closest('a[href]') : null;
      if (!(link instanceof HTMLAnchorElement) || !/^\/(links|book)\/[^/]+$/.test(link.pathname) || link.host === location.host) return;
      const to = new URL(link.href);
      const { page, referrer } = cameFrom(key);
      if (link.pathname.startsWith('/links/')) {
        to.searchParams.set('from', page);
        if (referrer !== undefined) to.searchParams.set('by', referrer);
      } else {
        for (const [name, value] of new URL(page).searchParams) if (CAMPAIGN.test(name) && !to.searchParams.has(name)) to.searchParams.set(name, value);
      }
      const referral = referralOf(key);
      if (referral !== null && !to.searchParams.has('ref')) to.searchParams.set('ref', referral.ref);
      link.href = to.href;
    },
    true,
  );

  const own = !key.startsWith('trk_');
  const here = () => {
    const url = location.href.replace(/#(?![!/]).*$/, '');
    return own ? tellable(url) : url.slice(0, 2000);
  };
  let previous = document.referrer;
  let counted = '';
  const arrived = new URL(location.href);
  if (own && arrived.searchParams.has('ps-counted')) {
    arrived.searchParams.delete('ps-counted');
    history.replaceState(history.state, '', arrived);
    counted = here();
  }
  const record = async () => {
    const url = here();
    if (url === counted) return tellForms();
    counted = url;
    const token = device();
    const answer = await call<{ counted: boolean; visitorToken: string | null; version: string | null }>('sites.visits.record', {
      url,
      siteKey: key,
      ...(previous !== '' ? { referrer: previous.slice(0, 2000) } : {}),
      ...(token !== null ? { visitorToken: token } : {}),
    });
    previous = url;
    if (!answer.ok) return;
    store(TOKEN, answer.data.visitorToken);
    keepReferral(key, answer.data.visitorToken !== null);
    keepArrival(key, answer.data.visitorToken !== null);
    tellForms();
    const second = new URL(location.href);
    if (!own || answer.data.version !== 'b' || second.searchParams.get('ps-split') === 'b') return;
    second.searchParams.set('ps-split', 'b');
    second.searchParams.set('ps-counted', '1');
    location.replace(second);
  };

  tracker.track = (name, properties) => {
    if (typeof name !== 'string' || name.trim() === '' || name.length > 100) {
      warn('an event needs a name of 1 to 100 characters.');
      return;
    }
    then(async () => {
      const token = device();
      const answer = await call<{ recorded: boolean; visitorToken: string | null }>(
        'sites.tracking.events.record',
        { siteKey: key, url: location.href.slice(0, 2000), name: name.trim(), properties: flat(properties), eventKey: eventKey(), ...(token !== null ? { visitorToken: token } : {}) },
        { keepalive: true },
      );
      if (!answer.ok) warn(`${name}: ${answer.message}`);
      else store(TOKEN, answer.data.visitorToken);
    });
  };

  tracker.identify = (person) => {
    const p = (person !== null && typeof person === 'object' ? person : {}) as Record<string, unknown>;
    const text = (name: string) => {
      const value = p[name];
      return typeof value === 'string' && value.trim() !== '' ? { [name]: value.trim() } : {};
    };
    const named = { ...text('email'), ...text('phone'), ...text('signature') };
    if (named['email'] === undefined && named['phone'] === undefined) {
      warn('identify needs an email or a phone.');
      return;
    }
    refer(named['email']);
    then(async () => {
      const token = stored(TOKEN);
      if (token === null) return;
      const answer = await call<{ identified: boolean; visitorToken: string | null }>('sites.tracking.identify', { siteKey: key, url: location.href.slice(0, 2000), visitorToken: token, ...named });
      if (!answer.ok) warn(`identify: ${answer.message}`);
    });
  };

  tracker.consent = (choice) => {
    const given = typeof choice === 'boolean' ? { analytics: choice, marketing: choice, preferences: choice } : choice !== null && typeof choice === 'object' ? (choice as Record<string, unknown>) : null;
    if (given === null) {
      warn('consent takes true, false, or { analytics, marketing, preferences }.');
      return;
    }
    const choices = { analytics: given['analytics'] === true, marketing: given['marketing'] === true, preferences: given['preferences'] === true };
    then(async () => {
      const token = device();
      const answer = await call<{ visitorToken: string }>('sites.visitor.consent', { url: location.href.slice(0, 2000), siteKey: key, choices, ...(token !== null ? { visitorToken: token } : {}) });
      if (!answer.ok) {
        warn(`consent: ${answer.message}`);
        return;
      }
      store(CHOICE, answer.data.visitorToken);
      store(TOKEN, choices.analytics ? answer.data.visitorToken : null);
      keepReferral(key, choices.analytics);
      keepArrival(key, choices.analytics);
    });
  };

  for (const name of ['pushState', 'replaceState'] as const) {
    const original = history[name].bind(history);
    history[name] = (...args: Parameters<History['pushState']>) => {
      original(...args);
      void record();
    };
  }
  window.addEventListener('popstate', () => void record());

  document.addEventListener(
    'submit',
    (event) => {
      const form = event.target;
      if (form instanceof HTMLFormElement && (capture || form.hasAttribute('data-ps-form'))) refer(form.querySelector<HTMLInputElement>('input[type="email"], input[name="email" i]')?.value);
    },
    true,
  );

  if (capture) document.addEventListener(
    'submit',
    (event) => {
      const form = event.target;
      if (!(form instanceof HTMLFormElement) || form.hasAttribute('data-ps-form') || form.querySelector('input[name="_revision"]')) return;
      const fields: Record<string, string> = {};
      for (const element of Array.from(form.elements)) {
        if (!(element instanceof HTMLInputElement || element instanceof HTMLSelectElement || element instanceof HTMLTextAreaElement)) continue;
        const name = (element.name || element.id).slice(0, 200);
        if (name === '' || SECRET.test(name) || SECRET.test(element.getAttribute('autocomplete') ?? '')) continue;
        if (element instanceof HTMLInputElement) {
          if (['password', 'hidden', 'file', 'submit', 'button', 'reset', 'image'].includes(element.type)) continue;
          if ((element.type === 'checkbox' || element.type === 'radio') && !element.checked) continue;
        }
        if (element.value === '') continue;
        fields[name] = fields[name] === undefined ? element.value.slice(0, 10_000) : `${fields[name]}, ${element.value}`.slice(0, 10_000);
      }
      if (Object.keys(fields).length === 0) return;
      const index = Array.from(document.forms).indexOf(form);
      const formKey = (form.id || form.getAttribute('name') || (form.getAttribute('action') ? new URL(form.action, location.href).pathname : '') || `form-${index}`).slice(0, 200);
      const token = stored(TOKEN);
      void call(
        'sites.tracking.capture',
        { siteKey: key, pageUrl: location.href.slice(0, 2000), formKey, fields, ...(window.top !== window ? { frameHost: location.host } : {}), ...(token !== null ? { visitorToken: token } : {}) },
        { keepalive: true },
      );
    },
    true,
  );

  then(record);
  for (const [name, args] of queued.splice(0)) {
    if (name === 'track') tracker.track(args[0], args[1]);
    else if (name === 'identify') tracker.identify(args[0]);
    else if (name === 'consent') tracker.consent(args[0]);
  }
}

void start();

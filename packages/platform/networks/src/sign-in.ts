// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import { productName } from '@mados/shared';
import { connectionMark, connectionStyles } from './connection-page.ts';

const STATE_MS = 60 * 60_000;

export interface SignInPlace {
  subAccountId: string;
  userId?: string;
  startedBy?: string | null;
}

export type SignInRecipient = { product: string; subAccount: string; account: string; user: string | null };

export type SignInConfirmation = (ask: { origin: string | null; subAccountId: string; userId: string | null }) => Promise<SignInRecipient | null>;

export interface SignInState {
  subAccountId: string;
  network: string;
  expiresAt: number;
  origin: string | null;
  object: string | null;
  user: string | null;
}

interface StateBody {
  s: string;
  n: string;
  e: number;
  o: string | null;
  r: string;
  b?: string;
  u?: string;
  w?: string;
}

export interface SignIn {
  redirectUri(network: string): string;
  state(place: SignInPlace, network: string, origin: string | null, object?: string): string;
  check(state: string, place: SignInPlace, network: string, object?: string): boolean;
  read(state: string): SignInState | null;
  verifier(state: string): string;
  challenge(state: string): string;
  callback(request: Request): Promise<Response>;
}

export interface SignInOptions {
  key: Buffer;
  hookBase: string;
  now: () => number;
  purpose?: string;
  path?: string;
  resultKey?: string;
  confirmation: SignInConfirmation | null;
}

const b64 = (bytes: Buffer): string => bytes.toString('base64url');

export function createSignIn(options: SignInOptions): SignIn {
  const { key, now } = options;
  const purpose = options.purpose ?? 'social';
  const path = (options.path ?? '/social/callback').replace(/\/+$/, '');
  const base = options.hookBase.replace(/\/+$/, '');
  const sign = (text: string) => b64(createHmac('sha256', key).update(`${purpose}-sign-in:${text}`).digest());
  const escaped = path.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const callbackPath = new RegExp(`${escaped}/([a-z0-9-]{1,63})$`);

  function read(state: string): StateBody | null {
    const dot = state.lastIndexOf('.');
    if (dot <= 0 || state.length > 2000) return null;
    const body = state.slice(0, dot);
    const given = Buffer.from(state.slice(dot + 1));
    const wanted = Buffer.from(sign(body));
    if (given.length !== wanted.length || !timingSafeEqual(given, wanted)) return null;
    try {
      const parsed = JSON.parse(Buffer.from(body, 'base64url').toString('utf8')) as Partial<StateBody>;
      if (typeof parsed.s !== 'string' || typeof parsed.n !== 'string' || typeof parsed.e !== 'number' || typeof parsed.r !== 'string') return null;
      if (parsed.e <= now()) return null;
      return { s: parsed.s, n: parsed.n, e: parsed.e, o: typeof parsed.o === 'string' ? parsed.o : null, r: parsed.r, ...(typeof parsed.b === 'string' ? { b: parsed.b } : {}), ...(typeof parsed.u === 'string' ? { u: parsed.u } : {}), ...(typeof parsed.w === 'string' ? { w: parsed.w } : {}) };
    } catch {
      return null;
    }
  }

  const verifier = (state: string) => b64(createHmac('sha256', key).update(`${purpose}-pkce:${state}`).digest());
  const message = `${purpose}-sign-in`;
  const named = options.resultKey ?? 'network';

  return {
    redirectUri: (network) => `${base}${path}/${network}`,
    state(place, network, origin, object) {
      const body: StateBody = { s: place.subAccountId, n: network, e: now() + STATE_MS, o: origin, r: b64(randomBytes(9)), ...(object === undefined ? {} : { b: object }), ...(place.userId === undefined ? {} : { u: place.userId }), ...(place.startedBy == null ? {} : { w: place.startedBy }) };
      const text = b64(Buffer.from(JSON.stringify(body), 'utf8'));
      return `${text}.${sign(text)}`;
    },
    check(state, place, network, object) {
      const body = read(state);
      return body !== null && body.s === place.subAccountId && body.n === network && (body.b ?? null) === (object ?? null) && (body.u ?? null) === (place.userId ?? null);
    },
    read(state) {
      const body = read(state);
      return body === null ? null : { subAccountId: body.s, network: body.n, expiresAt: body.e, origin: body.o, object: body.b ?? null, user: body.w ?? body.u ?? null };
    },
    verifier,
    challenge: (state) => b64(createHash('sha256').update(verifier(state)).digest()),
    async callback(request) {
      const url = new URL(request.url);
      const network = callbackPath.exec(url.pathname)?.[1] ?? '';
      const state = url.searchParams.get('state') ?? '';
      const body = read(state);
      if (!body || body.n !== network) return signInPage({ status: 400, message: 'This sign-in link is not valid or has expired. Start connecting again from the app.', origin: null, result: null, type: message });
      const jar = `__Host-sign-in-${sign(`jar:${state}`).slice(0, 16)}`;
      const given = url.searchParams.get('code');
      const kept = (request.headers.get('cookie') ?? '').split(/;\s*/).find((c) => c.startsWith(`${jar}=`))?.slice(jar.length + 1);
      const code = (given ?? decodeURIComponent(kept ?? '')).replace(/#_$/, '');
      const reason = url.searchParams.get('error');
      const error = url.searchParams.get('error_description') ?? reason;
      const errorCode = reason === null ? {} : { errorCode: reason.slice(0, 100) };
      if (code === '') return signInPage({ status: 200, message: error === null ? 'The network did not hand back a sign-in code.' : `The network did not connect: ${error.slice(0, 300)}`, origin: body.o, result: { [named]: network, error: error ?? 'no_code', ...errorCode, state }, type: message });
      const recipient = options.confirmation === null ? null : await options.confirmation({ origin: body.o, subAccountId: body.s, userId: body.w ?? body.u ?? null });
      if (recipient !== null) {
        if (given !== null) return new Response(null, { status: 303, headers: { location: `${url.pathname}?${new URLSearchParams({ state, confirm: '1' }).toString()}`, 'set-cookie': `${jar}=${encodeURIComponent(code)}; Path=/; Max-Age=${STATE_MS / 1000}; Secure; HttpOnly; SameSite=Lax`, 'cache-control': 'no-store', 'referrer-policy': 'no-referrer' } });
        const token = sign(`confirm:${state}:${code}`);
        const answer = url.searchParams.get('answer');
        if (answer === null) return signInPage({ status: 200, heading: 'Confirm before connecting', message: 'You approved access at the network. Choose Connect only if you started this yourself and want it connected to the Sub-account below.', origin: body.o, result: null, type: message, confirm: { recipient, fields: { state, confirm: '1', token } } });
        const sent = Buffer.from(url.searchParams.get('token') ?? '');
        if (answer !== 'connect' || sent.length !== token.length || !timingSafeEqual(sent, Buffer.from(token))) return signInPage({ status: 200, message: 'Nothing was connected. You can close this window.', origin: null, result: null, type: message });
      }
      const address = recipient === null ? {} : { address: `${base}${path}/${network}?${new URLSearchParams({ state, code }).toString()}` };
      return signInPage({ status: 200, message: 'Connected at the network. You can close this window.', origin: body.o, result: { [named]: network, code, state }, type: message, ...address });
    },
  };
}

const NOT_FINISHED = 'Not connected yet: this window lost its link to the app. Copy the address below and paste it into the sign-in box in the app to finish connecting.';

const LABELS: Readonly<Record<string, string>> = { code: 'Sign-in code', state: 'State', wabaId: 'WhatsApp Business Account', phoneNumberId: 'Phone number id' };

export const escapeHtml = (text: string): string => text.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

export const scriptValue = (value: unknown): string => JSON.stringify(value).replace(/</g, '\\u003c');

export interface SignInPageOptions {
  status: number;
  heading?: string;
  message: string;
  origin: string | null;
  result: Record<string, string> | null;
  type: string;
  run?: { body: string; script: string; hosts: readonly string[] };
  confirm?: { recipient: SignInRecipient; fields?: Record<string, string> };
  address?: string;
}

export function signInPage(options: SignInPageOptions): Response {
  const { status, message, origin, result, type } = options;
  const data = scriptValue({ type, ...result });
  const target = origin === null ? null : scriptValue(origin);
  const copy = (r: Record<string, string>) =>
    Object.entries(r)
      .filter(([name]) => name !== 'network' && name !== 'channel')
      .map(([name, value]) => `<p>${escapeHtml(LABELS[name] ?? name)}:</p><pre>${escapeHtml(value)}</pre>`)
      .join('');
  const shown = result !== null && 'code' in result && origin === null ? copy(result) : '';
  const nonce = b64(randomBytes(16));
  const lost = target !== null && result !== null && 'code' in result && !options.run;
  const showLost = `var s=document.getElementById('said'),l=document.getElementById('lost'),a=document.getElementById('lost-address');if(s)s.hidden=true;if(a)a.textContent=${options.address === undefined ? "location.href.replace(/#.*$/,'')" : scriptValue(options.address)};if(l)l.hidden=false;`;
  const showCopy = `var o=document.getElementById('copy');if(o){o.textContent='';Object.keys(d).forEach(function(k){if(k==='type'||k==='network'||k==='channel')return;var p=document.createElement('p');p.textContent=(${scriptValue(LABELS)}[k]||k)+':';var v=document.createElement('pre');v.textContent=String(d[k]);o.appendChild(p);o.appendChild(v);});}`;
  const handBack = `function done(r){var d=Object.assign({type:${scriptValue(type)}},r);${target === null ? showCopy : `try{if(window.opener){window.opener.postMessage(d,${target});window.close();return;}}catch(e){}${showCopy}`}}`;
  let script = '';
  if (options.run) script = `<script nonce="${nonce}">${handBack}\n${options.run.script}</script>`;
  else if (target !== null && result !== null) script = `<script nonce="${nonce}">(function(){try{if(window.opener){window.opener.postMessage(${data},${target});window.close();return;}}catch(e){}${lost ? showLost : ''}})();</script>`;
  const lostBlock = lost ? `<div id="lost" hidden><p>${escapeHtml(NOT_FINISHED)}</p><pre id="lost-address"></pre></div>` : '';
  const hosts = options.run ? options.run.hosts.map((h) => `https://${h}`).join(' ') : '';
  const csp = options.run
    ? `default-src 'none'; script-src 'nonce-${nonce}' ${hosts}; connect-src ${hosts}; frame-src ${hosts}; img-src ${hosts} data:; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`
    : "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-ancestors 'none'";
  const said = `<p id="said">${escapeHtml(message)}</p>`;
  const body = options.run ? options.run.body : `${said}${lostBlock}${shown}`;
  const heading = options.heading === undefined ? null : escapeHtml(options.heading);
  const workspace = heading && origin ? `<dl><dt>Workspace</dt><dd>${escapeHtml(new URL(origin).host)}</dd></dl>` : '';
  const who = options.confirm?.recipient;
  const product = escapeHtml(who?.product ?? productName());
  const named = who ? `<dl>${[['Sub-account', who.subAccount], ['Account', who.account], ['Started by', who.user ?? 'Not named'], ['Goes back to', origin === null ? 'Shown on this page, to copy' : new URL(origin).host]].map(([t, d]) => `<dt>${escapeHtml(t ?? '')}</dt><dd>${escapeHtml(d ?? '')}</dd>`).join('')}</dl>` : workspace;
  const fields = Object.entries(options.confirm?.fields ?? {}).map(([n, v]) => `<input type="hidden" name="${escapeHtml(n)}" value="${escapeHtml(v)}">`).join('');
  const form = fields === '' ? '' : `<form method="get">${fields}<button name="answer" value="connect">Connect</button> <button name="answer" value="cancel">Cancel</button></form>`;
  const content = heading === null
    ? `${options.run ? said : ''}${body}<div id="copy"></div>`
    : `<main><header><img src="${connectionMark}" alt="" width="32" height="32">${product}</header><section><h1>${heading}</h1>${said}${lostBlock}${named}${form}${options.run?.body ?? shown}<div id="copy"></div></section></main>`;
  const style = heading === null ? 'body{font-family:system-ui,sans-serif;max-width:40rem;margin:3rem auto;padding:0 1rem}' : connectionStyles;
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${heading === null ? 'Sign-in' : `${heading} · ${product}`}</title><style>${style}</style></head><body>${content}${script}</body></html>`;
  return new Response(html, {
    status,
    headers: {
      'content-type': 'text/html; charset=utf-8',
      'cache-control': 'no-store',
      'referrer-policy': 'no-referrer',
      'content-security-policy': heading !== null && !options.run ? `${csp}; img-src data:` : csp,
    },
  });
}

export interface RelaySignInAsks {
  start(input: { network: string; subAccountId: string; returnTo: string; state: string }): Promise<{ url: string; expiresAt: string }>;
}

export async function relayAuthorize(relay: RelaySignInAsks, signIn: SignIn, ask: { place: SignInPlace; network: string; callback?: string; origin: string | null; object?: string }): Promise<string> {
  const state = signIn.state(ask.place, ask.callback ?? ask.network, ask.origin, ask.object);
  const returnTo = signIn.redirectUri(ask.callback ?? ask.network);
  const { url } = await relay.start({ network: ask.network, subAccountId: ask.place.subAccountId, returnTo, state });
  const link = new URL(url);
  link.searchParams.set('state', state);
  link.searchParams.set('redirect_uri', returnTo);
  return link.toString();
}

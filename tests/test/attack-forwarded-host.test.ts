// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ProxyTrust } from '@mados/identity';
import { refusedForOrigin } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot, restDriver, type ClientFetch, type Driver, type Harness, type Outcome } from '../src/index.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ trust: PRODUCTION_EDGE });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const PRODUCTION_EDGE: ProxyTrust = {
  trustedProxies: ['127.0.0.1'],
  peerAddress: (request) => (request.headers.has('x-forwarded-for') ? '127.0.0.1' : undefined),
  forwardedHost: false,
};

const OUTSIDE = 'attacker.example';
const NAMING_OUTSIDE: Record<string, string> = {
  'x-forwarded-for': '198.51.100.23',
  'x-forwarded-host': OUTSIDE,
  'x-forwarded-proto': 'http',
  'x-forwarded-port': '80',
  forwarded: `for=198.51.100.23;host=${OUTSIDE};proto=http`,
  'x-original-host': OUTSIDE,
  'x-host': OUTSIDE,
};

function restWith(host: string, headers: Record<string, string>, options: { subAccountId?: string | null; token?: () => Promise<string | null> } = {}): Driver {
  const fetch: ClientFetch = (url, init) => h.fetch(url, { ...init, headers: { ...init.headers, ...headers } });
  return restDriver({ registry: h.registry, client: h.client, fetch, host, subAccountId: options.subAccountId ?? null, token: options.token ?? (() => Promise.resolve(null)) });
}

const answer = (o: Outcome): string => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);

async function mailTo(email: string, mark: number, waitMs = 15_000) {
  for (const end = Date.now() + waitMs; ; await new Promise((resolve) => setTimeout(resolve, 100))) {
    const mail = h.fakes.email.sent.slice(mark).filter((m) => m.to.includes(email));
    if (mail.length > 0 || Date.now() > end) return mail;
  }
}

const whole = (m: { subject: string; text?: string; html?: string; headers?: Readonly<Record<string, string>> }): string =>
  [m.subject, m.text ?? '', m.html ?? '', ...Object.entries(m.headers ?? {}).flat()].join('\n');

function linksTo(m: { text?: string; html?: string }, path: string): string[] {
  const found = [...`${m.text ?? ''}\n${m.html ?? ''}`.matchAll(/https?:\/\/[^\s"'<>]+/g)].map((x) => new URL(x[0].replace(/&amp;/g, '&')));
  return [...new Set(found.filter((u) => u.pathname.startsWith(path)).map((u) => `${u.protocol}//${u.host}`))];
}

describe('links the install writes into emails', () => {
  it("a password reset asked for with forwarding headers naming an outside host: the email's link opens on the Brand's own host over https, and the outside host is named nowhere in it", async () => {
    const user = h.world.user('Owner of Harbor');
    const host = h.world.brandFor(user, h.world.subAccount('Acme')).host;
    const mark = h.fakes.email.sent.length;
    const asked = await restWith(host, NAMING_OUTSIDE).call('auth.password-reset.request', { email: user.email });
    const mail = await mailTo(user.email, mark);
    expect(
      { asked: answer(asked), emails: mail.length, links: mail.flatMap((m) => linksTo(m, '/auth/password-reset/open')), namesOutside: mail.some((m) => whole(m).includes(OUTSIDE)) },
      mail.map(whole).join('\n---\n'),
    ).toEqual({ asked: 'ok', emails: 1, links: [`https://${host}`], namesOutside: false });
  });

  it("an invitation sent with forwarding headers naming an outside host: the email's link opens on the Brand's own host over https, and the outside host is named nowhere in it", async () => {
    const owner = h.as('Owner of Harbor', { subAccount: 'Acme' });
    const email = `forwarded-${Date.now().toString(36)}@example.com`;
    const mark = h.fakes.email.sent.length;
    const invited = await restWith(owner.host, NAMING_OUTSIDE, { subAccountId: owner.subAccountId, token: () => owner.token('rest') }).call('users.invite', { email, role: { builtIn: 'user' } });
    const mail = await mailTo(email, mark);
    expect(
      { invited: answer(invited), emails: mail.length, links: mail.flatMap((m) => linksTo(m, '/auth/invitations/open')), namesOutside: mail.some((m) => whole(m).includes(OUTSIDE)) },
      mail.map(whole).join('\n---\n'),
    ).toEqual({ invited: 'ok', emails: 1, links: [`https://${owner.host}`], namesOutside: false });
  });
});

describe('a Host nobody bound', () => {
  it("a password reset sent to an unbound Host whose X-Forwarded-Host names the Brand's host is refused, and no email goes", async () => {
    const user = h.world.user('Lee');
    const host = h.world.brandFor(user, h.world.subAccount('Birch')).host;
    const mark = h.fakes.email.sent.length;
    const asked = await restWith(OUTSIDE, { 'x-forwarded-for': '198.51.100.24', 'x-forwarded-host': host, forwarded: `for=198.51.100.24;host=${host}` }).call('auth.password-reset.request', { email: user.email });
    const mail = await mailTo(user.email, mark, 3_000);
    expect({ refused: !asked.ok, emails: mail.length }, `${answer(asked)}; ${mail.map(whole).join('\n---\n')}`).toEqual({ refused: true, emails: 0 });
  });
});

describe("a visitor tool's other origins (visitor.allowedHosts)", () => {
  async function form() {
    const owner = h.as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest');
    const made = await owner.call('sites.forms.create', { name: `Forwarded ${Date.now().toString(36)}`, fields: [{ key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email' }] });
    if (!made.ok) throw new Error(`making the form: ${answer(made)}`);
    const id = (made.data as { id: string }).id;
    const published = await owner.call('sites.forms.update', { id, publish: true });
    if (!published.ok) throw new Error(`publishing the form: ${answer(published)}`);
    const visitor = (headers: Record<string, string>) => restWith(h.world.brand('Harbor Digital').host, headers, { subAccountId: h.world.subAccount('Acme').id });
    const submit = (headers: Record<string, string>) => visitor(headers).call('sites.forms.submit', { formId: id, answers: { email: `visitor-${Date.now().toString(36)}@example.com` } });
    return { submit };
  }

  it('a submit from a page on a host the form does not list is refused as from another origin, and the same submit with no Origin goes', async () => {
    const { submit } = await form();
    const outside = await submit({ origin: `https://${OUTSIDE}` });
    const own = await submit({});
    expect({ outside: !outside.ok && refusedForOrigin(outside.error), own: answer(own) }, answer(outside)).toEqual({ outside: true, own: 'ok' });
  });

  it('regression: a submit from a page on a host the form does not list, naming that host in X-Forwarded-Host, is refused as from another origin, sent straight or through our edge', async () => {
    const { submit } = await form();
    const straight = await submit({ origin: `https://${OUTSIDE}`, 'x-forwarded-host': OUTSIDE });
    const edge = await submit({ origin: `https://${OUTSIDE}`, 'x-forwarded-host': OUTSIDE, 'x-forwarded-for': '198.51.100.25' });
    expect({ straight: !straight.ok && refusedForOrigin(straight.error), edge: !edge.ok && refusedForOrigin(edge.error) }, `${answer(straight)}; ${answer(edge)}`).toEqual({ straight: true, edge: true });
  });
});

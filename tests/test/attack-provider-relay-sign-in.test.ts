// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import { channelNetwork, relayChannelProvider } from '@mados/conversations';
import { createSignIn, relayAuthorize } from '@mados/networks';
import { DIRECTION_VERSION, RELAY_SIGN_IN_PATH, RelayRefusal, RelayUncertain, SIGN_IN_SEAM } from '@mados/relay';
import { socialSeam } from '@mados/marketing';
import { ACME, BIRCH, KEY_B, MINUTE, RELAY, T0, UUID, holdsToken, returnTo, storedAs, thrown, world } from './attack-provider-relay-sign-in.ts';

const iso = (ms: number) => new Date(ms).toISOString();
const sha256 = (text: string) => createHash('sha256').update(text).digest('hex');
const WHATSAPP = channelNetwork('whatsapp');
const PINTEREST = 'social.pinterest';

function refusedBySignIn(error: unknown): string {
  expect(error).toBeInstanceOf(Error);
  expect(error).not.toBeInstanceOf(RelayRefusal);
  expect(error).not.toBeInstanceOf(RelayUncertain);
  expect({ name: (error as Error).name, code: (error as { code?: unknown }).code }).toEqual({ name: 'RelaySignInRefused', code: 'invalid' });
  return (error as Error).message;
}

describe('asking a relay for a sign-in', () => {
  it('`networks` lists what the relay signs in to, and `start` answers a page under the relay\'s address, good for 10 minutes, in a call for the Sub-account under a random id', async () => {
    const w = world();
    const a = w.install();
    expect(await a.signIn.networks()).toEqual([
      { name: 'messaging.whatsapp', label: 'whatsapp' },
      { name: 'messaging.facebook', label: 'facebook' },
      { name: 'messaging.instagram', label: 'instagram' },
      { name: 'social.pinterest', label: 'pinterest' },
      { name: 'social.tiktok', label: 'tiktok' },
    ]);
    const ask = { network: WHATSAPP, subAccountId: ACME, returnTo: returnTo('whatsapp'), state: 'st.ate_of-the~install' };
    const started = await a.signIn.start(ask);
    expect(started.url.startsWith(`${RELAY}${RELAY_SIGN_IN_PATH}/`)).toBe(true);
    expect(started.expiresAt).toBe(iso(T0 + 10 * MINUTE));
    expect(started.url).not.toContain(ask.state);
    const call = w.sent.at(-1);
    expect(call?.call).toEqual({ seam: 'relay.sign-in', method: 'start', args: [ask], subAccountId: ACME });
    expect(call?.id).toMatch(UUID);
    expect((await a.signIn.start(ask)).url).not.toBe(started.url);
  });

  it('`start` is refused for a network the relay does not sign in to and for an address a browser is not sent back to, and answers no page', async () => {
    const w = world();
    const a = w.install();
    const ask = { network: WHATSAPP, subAccountId: ACME, returnTo: returnTo('whatsapp'), state: 'state-of-the-install' };
    for (const network of ['messaging.telegram', 'social.youtube', 'whatsapp', '', '__proto__', 'constructor']) {
      expect(refusedBySignIn(await thrown(a.signIn.start({ ...ask, network }))), network).toContain('does not sign in to');
    }
    for (const bad of ['http://hooks.install-a.example/relay/sign-in/whatsapp', 'https://user:pw@hooks.install-a.example/back', 'https://hooks.install-a.example/back#code', 'javascript:alert(1)', 'not an address', '']) {
      expect(refusedBySignIn(await thrown(a.signIn.start({ ...ask, returnTo: bad }))), bad).toContain('returnTo');
    }
    expect(w.heard.join('\n')).not.toContain(RELAY_SIGN_IN_PATH);
  });
});

describe("the relay's sign-in page", () => {
  it('sends the browser back to the address the install gave at `start`, with the state as it was given and a one-time code, whatever the page\'s own address says', async () => {
    const w = world();
    const a = w.install();
    const state = 'eyJzIjoic3ViIn0.c2lnbmVk-_~';
    const { url } = await a.signIn.start({ network: WHATSAPP, subAccountId: ACME, returnTo: `${returnTo('whatsapp')}?from=settings`, state });
    const { code } = w.meta.signIn([{ channel: 'whatsapp', name: 'Acme Bakery' }], { one: true });
    const { status, back, headers } = await w.open(`${url}?state=another-state&redirect_uri=${encodeURIComponent('https://evil.example/take')}`, code);
    expect(status).toBe(302);
    expect(headers.get('cache-control')).toBe('no-store');
    expect(`${back?.origin ?? ''}${back?.pathname ?? ''}`).toBe(returnTo('whatsapp'));
    expect(back?.searchParams.get('from')).toBe('settings');
    expect(back?.searchParams.get('state')).toBe(state);
    expect(back?.searchParams.get('code') ?? '').toMatch(/^[A-Za-z0-9_-]{32}$/);
    expect(back?.searchParams.get('error')).toBeNull();
    expect(back?.toString()).not.toContain(code);
  });

  it('opens once, and only within 10 minutes of `start`: again, later, or under a ticket nobody was given, it is 404 and nothing is connected', async () => {
    const w = world();
    const a = w.install();
    const ask = { network: WHATSAPP, subAccountId: ACME, returnTo: returnTo('whatsapp'), state: 'state-of-the-install' };
    const first = await a.signIn.start(ask);
    expect((await w.open(first.url, w.meta.signIn([{ channel: 'whatsapp', name: 'One' }]).code)).status).toBe(302);
    const again = await w.open(first.url, w.meta.signIn([{ channel: 'whatsapp', name: 'Two' }]).code);
    expect({ status: again.status, back: again.back }).toEqual({ status: 404, back: null });
    const late = await a.signIn.start(ask);
    w.clock.now = T0 + 10 * MINUTE + 1_000;
    expect((await w.open(late.url, w.meta.signIn([{ channel: 'whatsapp', name: 'Three' }]).code)).status).toBe(404);
    expect((await w.open(`${RELAY}${RELAY_SIGN_IN_PATH}/nobody-was-given-this`, w.meta.signIn([{ channel: 'whatsapp', name: 'Four' }]).code)).status).toBe(404);
    expect(w.broker.directions).toHaveLength(1);
  });

  it('when the network refuses the sign-in, sends the browser back with sign_in_failed and the network\'s reason, and keeps nothing', async () => {
    const w = world();
    const a = w.install();
    const { url } = await a.signIn.start({ network: WHATSAPP, subAccountId: ACME, returnTo: returnTo('whatsapp'), state: 'state-of-the-install' });
    const { code } = w.meta.signIn([{ channel: 'whatsapp', name: 'Acme Bakery' }], { refuse: 'This number is registered to another WhatsApp Business account.' });
    const { back } = await w.open(url, code);
    expect(Object.fromEntries(back?.searchParams ?? [])).toEqual({ state: 'state-of-the-install', error: 'sign_in_failed', error_description: 'This number is registered to another WhatsApp Business account.' });
    expect(w.broker.directions).toEqual([]);
    const other = await a.signIn.start({ network: WHATSAPP, subAccountId: ACME, returnTo: returnTo('whatsapp'), state: 's2-of-the-install' });
    const failed = await w.open(other.url, 'a-code-the-network-never-gave');
    expect(failed.back?.searchParams.get('error')).toBe('sign_in_failed');
    expect(failed.back?.searchParams.get('code')).toBeNull();
  });
});

describe('the direction', () => {
  it('without the person\'s agreement the relay gives back what the network granted, keeps nothing, records no direction and sends the browser back with access_denied and no code', async () => {
    const w = world();
    const a = w.install();
    const { url } = await a.signIn.start({ network: WHATSAPP, subAccountId: BIRCH, returnTo: returnTo('whatsapp'), state: 'state-of-the-install' });
    const { code, accounts } = w.meta.signIn([{ channel: 'whatsapp', name: 'Birch Dental' }], { one: true });
    w.person.agrees = false;
    const { status, back } = await w.open(url, code);
    expect(status).toBe(302);
    expect(Object.fromEntries(back?.searchParams ?? [])).toEqual({ state: 'state-of-the-install', error: 'access_denied' });
    expect(w.asks).toEqual([{ network: WHATSAPP, installId: 'install_a', subAccountId: BIRCH }]);
    expect(w.broker.directions).toEqual([]);
    expect(w.meta.revoked).toEqual([accounts[0]?.token]);
    const closed = await a.signIn.start({ network: WHATSAPP, subAccountId: BIRCH, returnTo: returnTo('whatsapp'), state: 's2-of-the-install' });
    expect(Object.fromEntries((await w.open(closed.url)).back?.searchParams ?? [])).toEqual({ state: 's2-of-the-install', error: 'access_denied' });
    expect(w.meta.revoked).toHaveLength(1);
    expect(holdsToken(w.heard.join('\n'), w.tokens())).toEqual([]);
  });

  it('with it, the relay records the direction (the connection, the network, the install, the Sub-account, the accounts chosen, the wording\'s version and when), and `finish` answers it as recorded', async () => {
    const w = world();
    const a = w.install();
    const { url } = await a.signIn.start({ network: PINTEREST, subAccountId: ACME, returnTo: returnTo('pinterest'), state: 'state-of-the-install' });
    w.clock.now = T0 + 2 * MINUTE;
    const { back } = await w.open(url, w.pinterest.signIn('Pat', ['board-1', 'board-2']));
    expect(w.asks).toEqual([{ network: PINTEREST, installId: 'install_a', subAccountId: ACME }]);
    w.clock.now = T0 + 5 * MINUTE;
    const signed = await a.signIn.finish({ code: back?.searchParams.get('code') ?? '', state: 'state-of-the-install' });
    const accounts = [{ ref: 'board-1', name: "Pat's board-1" }, { ref: 'board-2', name: "Pat's board-2" }];
    expect(w.broker.directions).toEqual([{ handle: signed.handle, network: PINTEREST, installId: 'install_a', subAccountId: ACME, accounts, givenAt: iso(T0 + 2 * MINUTE), version: DIRECTION_VERSION }]);
    expect(signed.direction).toEqual({ version: DIRECTION_VERSION, givenAt: iso(T0 + 2 * MINUTE) });
    expect(DIRECTION_VERSION).toBeGreaterThanOrEqual(1);
  });
});

describe('finishing a sign-in', () => {
  it('answers the handle, who signed in, the accounts with what the network\'s own sign-in tells, the rights and the direction, under the id relay.sign-in:finish:<SHA-256 of the code>, and never a token', async () => {
    const w = world();
    const a = w.install();
    const { code, accounts } = w.meta.signIn([{ channel: 'facebook', name: 'Acme Page' }, { channel: 'instagram', name: 'Acme Gram' }]);
    const { url } = await a.signIn.start({ network: 'messaging.facebook', subAccountId: ACME, returnTo: returnTo('facebook'), state: 'state-of-the-install' });
    const { back } = await w.open(url, code);
    const relayCode = back?.searchParams.get('code') ?? '';
    const signed = await a.signIn.finish({ code: relayCode, state: 'state-of-the-install' });
    const [page, gram] = accounts;
    expect(signed).toEqual({
      handle: expect.stringMatching(/^rh_[A-Za-z0-9_-]{24}$/) as string,
      network: 'messaging.facebook',
      subject: { name: 'Acme Page' },
      accounts: [
        { ref: page?.ref, name: 'Acme Page', channel: 'facebook', address: '@acme_page', externalId: page?.ref, displayName: 'Acme Page', abilities: ['messages'], webhookSecret: page?.secret },
        { ref: gram?.ref, name: 'Acme Gram', channel: 'instagram', address: '@acme_gram', externalId: gram?.ref, displayName: 'Acme Gram', abilities: ['messages'], webhookSecret: gram?.secret },
      ],
      rights: ['messages'],
      direction: { version: DIRECTION_VERSION, givenAt: iso(T0) },
    });
    expect(w.sent.at(-1)).toEqual({ key: 'rk_a', id: `relay.sign-in:finish:${sha256(relayCode)}`, call: { seam: 'relay.sign-in', method: 'finish', args: [{ code: relayCode, state: 'state-of-the-install' }] }, status: 200 });
    expect(w.meta.issued).toHaveLength(2);
    expect(holdsToken(w.heard.join('\n'), w.tokens())).toEqual([]);
    expect(holdsToken(JSON.stringify(signed), w.tokens())).toEqual([]);
  });

  it('whose answer was lost is asked again and answered as it was: one connection, one handle; the code itself works once', async () => {
    const w = world();
    const a = w.install();
    const { url } = await a.signIn.start({ network: PINTEREST, subAccountId: ACME, returnTo: returnTo('pinterest'), state: 'state-of-the-install' });
    const { back } = await w.open(url, w.pinterest.signIn('Pat', ['board-1']));
    const relayCode = back?.searchParams.get('code') ?? '';
    const finishing = { code: relayCode, state: 'state-of-the-install' };
    w.state.lose = 1;
    expect(await thrown(a.signIn.finish(finishing))).toBeInstanceOf(RelayUncertain);
    const signed = await a.signIn.finish(finishing);
    expect(signed.handle).toBe(w.broker.directions[0]?.handle);
    expect(await a.signIn.finish(finishing)).toEqual(signed);
    expect(new Set(w.sent.filter((s) => s.call.method === 'finish').map((s) => s.id))).toEqual(new Set([`relay.sign-in:finish:${sha256(relayCode)}`]));
    expect(w.broker.directions).toHaveLength(1);
    expect(refusedBySignIn(await thrown(a.connector.seam(SIGN_IN_SEAM).finish(finishing)))).toContain('used');
  });

  it('takes a code only from the install that started, and only within 10 minutes: another install, or the same one later, gets no handle', async () => {
    const w = world();
    const a = w.install();
    const b = w.install(KEY_B);
    const coded = async () => {
      const { url } = await a.signIn.start({ network: PINTEREST, subAccountId: ACME, returnTo: returnTo('pinterest'), state: 'state-of-the-install' });
      return (await w.open(url, w.pinterest.signIn('Pat', ['board-1']))).back?.searchParams.get('code') ?? '';
    };
    const stolen = await coded();
    const mark = w.heard.length;
    refusedBySignIn(await thrown(b.signIn.finish({ code: stolen, state: 'state-of-the-install' })));
    expect(w.heard.slice(mark).join('\n')).not.toContain('rh_');
    const used = await coded();
    const signed = await a.signIn.finish({ code: used, state: 'state-of-the-install' });
    const after = w.heard.length;
    refusedBySignIn(await thrown(b.signIn.finish({ code: used, state: 'state-of-the-install' })));
    expect(w.heard.slice(after).join('\n')).not.toContain(signed.handle);
    expect(w.sent.at(-1)).toMatchObject({ key: 'rk_b', id: `relay.sign-in:finish:${sha256(used)}`, status: 200 });
    const late = await coded();
    w.clock.now += 10 * MINUTE + 1_000;
    expect(refusedBySignIn(await thrown(a.signIn.finish({ code: late, state: 'state-of-the-install' })))).toContain('10 minutes');
    expect(w.broker.owns('install_a', { handle: signed.handle, network: PINTEREST })).toBe(true);
    expect(w.broker.owns('install_b', { handle: signed.handle, network: PINTEREST })).toBe(false);
  });

  it("that the relay's guard refuses is a refusal with the relay's reason, and leaves the code good: finished again once the guard lets it, it connects", async () => {
    let refuse: { status: 402 | 403; reason: string } | null = null;
    const w = world({ guard: () => Promise.resolve(refuse) });
    const a = w.install();
    const { url } = await a.signIn.start({ network: PINTEREST, subAccountId: ACME, returnTo: returnTo('pinterest'), state: 'state-of-the-install' });
    const relayCode = (await w.open(url, w.pinterest.signIn('Pat', ['board-1']))).back?.searchParams.get('code') ?? '';
    refuse = { status: 403, reason: 'relay.sign-in needs an Approved install, and this one is Instant.' };
    const error = await thrown(a.signIn.finish({ code: relayCode, state: 'state-of-the-install' }));
    expect(error).toBeInstanceOf(RelayRefusal);
    expect({ status: (error as RelayRefusal).status, message: (error as RelayRefusal).message }).toEqual({ status: 403, message: 'relay.sign-in needs an Approved install, and this one is Instant.' });
    refuse = null;
    const signed = await a.signIn.finish({ code: relayCode, state: 'state-of-the-install' });
    expect(signed.handle).toBe(w.broker.directions[0]?.handle);
  });
});

describe('a connection at the relay', () => {
  it('`status` says it is live, and after `disconnect` that it ended, why and when; `disconnect` answers the same again, the sign-in goes back to the network once, and every later call naming the handle is 403', async () => {
    const w = world();
    const a = w.install();
    const signed = await w.signedIn(a, PINTEREST, ACME, w.pinterest.signIn('Pat', ['board-1']));
    const about = { network: PINTEREST, accounts: [{ ref: 'board-1', name: "Pat's board-1" }], rights: ['publish', 'read'] };
    expect(await a.signIn.status({ handle: signed.handle })).toEqual({ state: 'live', ...about });
    const port = a.connector.seam(socialSeam('pinterest'));
    expect(await port.posts(signed.handle, 'board-1')).toEqual({ ok: true, posts: [] });
    w.clock.now = T0 + 5 * MINUTE;
    expect(await a.signIn.disconnect({ handle: signed.handle })).toEqual({ ended: true });
    expect(w.pinterest.revoked).toEqual(w.pinterest.issued);
    w.clock.now = T0 + 9 * MINUTE;
    expect(await a.signIn.disconnect({ handle: signed.handle })).toEqual({ ended: true });
    expect(w.pinterest.revoked).toHaveLength(1);
    expect(await a.signIn.status({ handle: signed.handle })).toEqual({ state: 'ended', reason: 'disconnected', endedAt: iso(T0 + 5 * MINUTE), ...about });
    const asked = w.pinterest.asked.length;
    const error = await thrown(port.posts(signed.handle, 'board-1'));
    expect(error).toBeInstanceOf(RelayRefusal);
    expect((error as RelayRefusal).status).toBe(403);
    expect(w.pinterest.asked).toHaveLength(asked);
    const other = await w.signedIn(a, 'social.tiktok', ACME, w.tiktok.signIn('Tia', ['tia']));
    w.broker.revoke(other.handle);
    expect(await a.signIn.status({ handle: other.handle })).toMatchObject({ state: 'ended', reason: 'revoked', endedAt: iso(T0 + 9 * MINUTE) });
    expect(((await thrown(a.connector.seam(socialSeam('tiktok')).posts(other.handle, 'tia'))) as RelayRefusal).status).toBe(403);
    expect(holdsToken(w.heard.join('\n'), w.tokens())).toEqual([]);
  });

  it("that shares a person's sign-in with another live connection leaves the sign-in at the network when it ends: only the last one's disconnect gives it back", async () => {
    const w = world();
    const a = w.install();
    const acme = await w.signedIn(a, PINTEREST, ACME, w.pinterest.signIn('Pat', ['board-1']));
    const birch = await w.signedIn(a, PINTEREST, BIRCH, w.pinterest.signIn('Pat', ['board-2']));
    expect(w.pinterest.issued).toHaveLength(1);
    expect(acme.handle).not.toBe(birch.handle);
    const port = a.connector.seam(socialSeam('pinterest'));
    expect(await a.signIn.disconnect({ handle: acme.handle })).toEqual({ ended: true });
    expect(w.pinterest.revoked).toEqual([]);
    expect(await port.posts(birch.handle, 'board-2')).toEqual({ ok: true, posts: [] });
    expect(((await thrown(port.posts(acme.handle, 'board-1'))) as RelayRefusal).status).toBe(403);
    expect(await a.signIn.disconnect({ handle: birch.handle })).toEqual({ ended: true });
    expect(w.pinterest.revoked).toEqual(w.pinterest.issued);
  });

  it("is its install's alone: another install's `status` is refused and learns nothing, and its `disconnect` ends nothing", async () => {
    const w = world();
    const a = w.install();
    const b = w.install(KEY_B);
    const signed = await w.signedIn(a, PINTEREST, ACME, w.pinterest.signIn('Pat', ['board-1']));
    const mark = w.heard.length;
    expect(refusedBySignIn(await thrown(b.signIn.status({ handle: signed.handle })))).toContain('no such connection');
    expect(await b.signIn.disconnect({ handle: signed.handle })).toEqual({ ended: true });
    expect(w.heard.slice(mark).join('\n')).not.toMatch(/board-1|Pat/);
    expect(w.pinterest.revoked).toEqual([]);
    expect(await a.signIn.status({ handle: signed.handle })).toMatchObject({ state: 'live' });
    expect(await a.connector.seam(socialSeam('pinterest')).posts(signed.handle, 'board-1')).toEqual({ ok: true, posts: [] });
  });
});

describe("madOps's own link and return, as apps/api composes a Channel through a relay", () => {
  const HOOKS = 'https://hooks.install-a.example';
  const BRAND = 'https://app.acme-agency.example';
  function composed(w: ReturnType<typeof world>, channel: string) {
    const a = w.install();
    const channelSignIn = createSignIn({ key: Buffer.alloc(32, 7), hookBase: HOOKS, now: () => w.clock.now, purpose: 'meta', path: '/relay/sign-in/channel', resultKey: 'channel', confirmation: null });
    const provider = relayChannelProvider(a.connector, channel, {
      signIn: {
        authorize: (place, origin) => relayAuthorize(a.signIn, channelSignIn, { place, network: channelNetwork(channel), callback: channel, origin }),
        checkState: (state, place) => channelSignIn.check(state, place, channel),
        required: true,
      },
      finish: (code, state) => a.signIn.finish({ code, state }),
      disconnect: (handle) => a.signIn.disconnect({ handle }),
    });
    return { a, channelSignIn, provider };
  }
  const place = (subAccountId: string) => ({ accountId: 'acct_harbor', subAccountId });

  it("the link is a page of the relay carrying the install's signed state; the browser comes back to the Channel's own return page on the hook host, which hands the code and state to the page the person started from", async () => {
    const w = world();
    const { channelSignIn, provider } = composed(w, 'whatsapp');
    const link = new URL((await provider.signIn?.authorize(place(ACME), BRAND)) ?? '');
    expect(`${link.origin}${link.pathname}`.startsWith(`${RELAY}${RELAY_SIGN_IN_PATH}/`)).toBe(true);
    const state = link.searchParams.get('state') ?? '';
    expect(link.searchParams.get('redirect_uri')).toBe(`${HOOKS}/relay/sign-in/channel/whatsapp`);
    expect(w.sent.at(-1)?.call).toEqual({ seam: 'relay.sign-in', method: 'start', args: [{ network: 'messaging.whatsapp', subAccountId: ACME, returnTo: `${HOOKS}/relay/sign-in/channel/whatsapp`, state }], subAccountId: ACME });
    expect(provider.signIn?.checkState(state, place(ACME))).toBe(true);
    expect(provider.signIn?.checkState(state, place(BIRCH))).toBe(false);
    expect(channelSignIn.check(state, place(ACME), 'facebook')).toBe(false);
    const { back } = await w.open(link.toString(), w.meta.signIn([{ channel: 'whatsapp', name: 'Acme Bakery' }], { one: true }).code);
    expect(`${back?.origin ?? ''}${back?.pathname ?? ''}`).toBe(`${HOOKS}/relay/sign-in/channel/whatsapp`);
    expect(back?.searchParams.get('state')).toBe(state);
    const relayCode = back?.searchParams.get('code') ?? '';
    const page = await channelSignIn.callback(new Request(back?.toString() ?? ''));
    const html = await page.text();
    expect(page.status).toBe(200);
    for (const part of ['whatsapp', relayCode, state, BRAND]) expect(html, part).toContain(part);
    expect((await channelSignIn.callback(new Request(back?.toString().replace('/channel/whatsapp', '/channel/facebook') ?? ''))).status).toBe(400);
    expect((await channelSignIn.callback(new Request(back?.toString().replace(encodeURIComponent(state), 'forged.state') ?? ''))).status).toBe(400);
  });

  it('`connect` finishes with the relay\'s code: each account takes the handle as its key and the direction as the relay recorded it, with what the network\'s own sign-in tells of it', async () => {
    const w = world();
    const { provider } = composed(w, 'facebook');
    const { code, accounts } = w.meta.signIn([{ channel: 'facebook', name: 'Acme Page' }, { channel: 'instagram', name: 'Acme Gram' }]);
    const link = (await provider.signIn?.authorize(place(ACME), BRAND)) ?? '';
    const { back } = await w.open(link, code);
    const out = await provider.connect?.({ code: back?.searchParams.get('code') ?? '', state: back?.searchParams.get('state') ?? '' }, { name: null, includeLinked: true, place: place(ACME) });
    const handle = storedAs(w.broker.directions[0]?.handle ?? '');
    const [page, gram] = accounts;
    const direction = { version: DIRECTION_VERSION, givenAt: iso(T0) };
    expect(out).toEqual({
      ok: true,
      accounts: [
        { channel: 'facebook', name: 'Acme Page', address: '@acme_page', externalId: page?.ref, displayName: 'Acme Page', abilities: ['messages'], webhookSecret: page?.secret, key: handle, direction },
        { channel: 'instagram', name: 'Acme Gram', address: '@acme_gram', externalId: gram?.ref, displayName: 'Acme Gram', abilities: ['messages'], webhookSecret: gram?.secret, key: handle, direction },
      ],
      offered: [{ channel: 'instagram', name: 'Acme Gram', externalId: gram?.ref }],
    });
    expect(holdsToken(JSON.stringify(out), w.tokens())).toEqual([]);
    const bare = w.meta.signIn([{ channel: 'facebook', name: 'Other Page' }]);
    expect(await provider.connect?.({ code: bare.code, state: back?.searchParams.get('state') ?? '' }, { name: null, includeLinked: false, place: place(ACME) })).toMatchObject({ ok: false });
    expect(await provider.connect?.({}, { name: null, includeLinked: false, place: place(ACME) })).toMatchObject({ ok: false });
    expect(w.broker.directions).toHaveLength(1);
  });

  it('`connect` while the relay does not answer connects nothing and says to try again; tried again with the same code once the relay is back, it connects once, also when the first answer was only lost', async () => {
    const w = world();
    const { provider } = composed(w, 'whatsapp');
    const coded = async () => {
      const back = (await w.open((await provider.signIn?.authorize(place(ACME), BRAND)) ?? '', w.meta.signIn([{ channel: 'whatsapp', name: 'Acme Bakery' }], { one: true }).code)).back;
      return { code: back?.searchParams.get('code') ?? '', state: back?.searchParams.get('state') ?? '' };
    };
    const given = { name: null, includeLinked: false, place: place(ACME) };
    const first = await coded();
    w.state.down = true;
    expect(await provider.connect?.(first, given)).toEqual({ ok: false, reason: 'The relay did not answer, so nothing was connected; try connecting again.' });
    w.state.down = false;
    expect(await provider.connect?.(first, given)).toMatchObject({ ok: true, accounts: [{ key: storedAs(w.broker.directions[0]?.handle ?? '') }] });
    const second = await coded();
    w.state.lose = 1;
    expect(await provider.connect?.(second, given)).toMatchObject({ ok: false, reason: expect.stringContaining('try connecting again') as string });
    expect(await provider.connect?.(second, given)).toMatchObject({ ok: true, accounts: [{ key: storedAs(w.broker.directions[1]?.handle ?? '') }] });
    expect(w.broker.directions).toHaveLength(2);
  });

  it("`release` gives a key up at the relay: the connection ends there and the sign-in goes back to the network; a relay that does not answer, or refuses for a cause that passes, is thrown, so the caller asks again, and a refusal that stands is nothing left to tell", async () => {
    let refuse: { status: 402 | 403; reason: string; code?: string } | null = null;
    const w = world({ guard: () => Promise.resolve(refuse) });
    const { a, provider } = composed(w, 'whatsapp');
    const connected = async () => {
      const { code, accounts } = w.meta.signIn([{ channel: 'whatsapp', name: 'Acme Bakery' }], { one: true });
      const back = (await w.open((await provider.signIn?.authorize(place(ACME), BRAND)) ?? '', code)).back;
      const out = await provider.connect?.({ code: back?.searchParams.get('code') ?? '', state: back?.searchParams.get('state') ?? '' }, { name: null, includeLinked: false, place: place(ACME) });
      return { handle: w.broker.directions.at(-1)?.handle ?? '', key: out?.ok ? (out.accounts[0]?.key ?? '') : '', token: accounts[0]?.token };
    };
    const first = await connected();
    expect(first.key).toBe(storedAs(first.handle));
    w.state.down = true;
    expect(await thrown(Promise.resolve(provider.release?.(first.key)))).toBeInstanceOf(RelayUncertain);
    w.state.down = false;
    expect(await a.signIn.status({ handle: first.handle })).toMatchObject({ state: 'live' });
    expect(w.meta.revoked).toEqual([]);
    await provider.release?.(first.key);
    await provider.release?.(first.key);
    expect(await a.signIn.status({ handle: first.handle })).toMatchObject({ state: 'ended', reason: 'disconnected' });
    expect(w.meta.revoked).toEqual([first.token]);
    expect(w.sent.filter((s) => s.call.method === 'disconnect').map((s) => [s.call.seam, s.call.args, s.status])).toEqual([
      ['relay.sign-in', [{ handle: first.handle }], null],
      ['relay.sign-in', [{ handle: first.handle }], 200],
      ['relay.sign-in', [{ handle: first.handle }], 200],
    ]);
    const second = await connected();
    for (const passes of [
      { status: 403, reason: 'This install is suspended.', code: 'suspended' },
      { status: 402, reason: "The install's balance cannot cover this call.", code: 'balance' },
    ] as const) {
      refuse = passes;
      const error = await thrown(Promise.resolve(provider.release?.(second.key)));
      refuse = null;
      expect(error, passes.code).toBeInstanceOf(RelayRefusal);
      expect({ status: (error as RelayRefusal).status, code: (error as RelayRefusal).code, message: (error as RelayRefusal).message }).toEqual({ status: passes.status, code: passes.code, message: passes.reason });
    }
    refuse = { status: 403, reason: 'A connection this call names is not one this install made through this relay.' };
    await provider.release?.(second.key);
    refuse = null;
    expect(await a.signIn.status({ handle: second.handle })).toMatchObject({ state: 'live' });
    expect(w.meta.revoked).toEqual([first.token]);
    await provider.release?.(second.key);
    expect(await a.signIn.status({ handle: second.handle })).toMatchObject({ state: 'ended', reason: 'disconnected' });
    expect(w.meta.revoked).toEqual([first.token, second.token]);
  });
});

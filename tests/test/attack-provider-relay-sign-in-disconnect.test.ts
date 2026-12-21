// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { channelSendHandles } from '@mados/conversations';
import { relaySendProvider } from '@mados/engine';
import { socialSeam } from '@mados/marketing';
import { RelayRefusal, relaySignIn } from '@mados/relay';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness, type Outcome } from '../src/index.ts';
import { MINUTE, later, poll } from './attack-bulk-send.ts';
import { fresh, stored } from './attack-conversations.ts';
import { may, message, sealedHandles } from './attack-provider-relay-sign-in.ts';
import { ok, rest } from './attack-records.ts';

const ADMIN = 'Acme Admin';
const SAM = 'Sam';
const INSTALL = 'install_harness';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true, relay: { channels: true, social: true } });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const said = (o: Outcome): string => (o.ok ? `ok ${JSON.stringify(o.data).slice(0, 300)}` : `refused ${o.error.code}: ${o.error.message} ${JSON.stringify(o.error.fields ?? [])}`);
const settle = async () => {
  await h.engine?.settle();
  await new Promise((resolve) => setTimeout(resolve, 300));
  await h.engine?.settle();
};
const signIns = (at: number) => h.fakes.relay.calls.slice(at).filter((c) => c.seam === 'relay.sign-in').map((c) => `${c.method ?? '?'}:${c.status ?? 'none'}`);
const ends = (at: number) => signIns(at).filter((c) => c.startsWith('disconnect:'));
const latest = () => h.fakes.relay.broker.directions.at(-1)?.handle ?? '';
const acme = () => h.world.subAccount('Acme').id;
const live = (handle: string, network: string) => h.fakes.relay.broker.owns(INSTALL, { handle, network, subAccountId: acme() });
const status = (handle: string) => relaySignIn(h.fakes.relay.connector).status({ handle });
function well(): void {
  h.fakes.relay.down(false);
  h.fakes.relay.garbleNext(0);
  h.fakes.relay.loseNext(0);
  h.fakes.relay.refuseNext(402, '', 0);
}

interface Account {
  id: string;
  channel: string;
  name: string;
  status: string;
}

describe('Channel accounts of one sign-in', () => {
  async function pair(): Promise<{ page: Account; gram: Account; names: { page: string; gram: string }; handle: string }> {
    const names = { page: fresh('Shared Page'), gram: fresh('Shared Gram') };
    const out = ok<{ connected: Account[] }>(
      await rest(h, ADMIN).call('channel-accounts.connect', { channel: 'facebook', name: names.page, includeLinked: true, credentials: { code: h.fakes.facebook.signIn({ name: names.page, linked: [{ name: names.gram, kind: 'professional' }] }) } }),
      'connecting the Page with its Instagram account',
    ).connected;
    const page = out.find((a) => a.channel === 'facebook');
    const gram = out.find((a) => a.channel === 'instagram');
    if (!page || !gram) throw new Error(`the sign-in connected ${out.map((a) => a.channel).join(', ')}`);
    return { page, gram, names, handle: latest() };
  }
  const disconnect = (id: string) => rest(h, ADMIN).call('channel-accounts.disconnect', { id });
  async function onePage(): Promise<{ page: Account; name: string; handle: string }> {
    const name = fresh('Lone Page');
    const out = ok<{ connected: Account[] }>(await rest(h, ADMIN).call('channel-accounts.connect', { channel: 'facebook', name, credentials: { code: h.fakes.facebook.signIn({ name }) } }), 'connecting a Page');
    const page = out.connected[0];
    if (!page) throw new Error('the sign-in connected nothing');
    return { page, name, handle: latest() };
  }
  const lostItems = async (id: string) =>
    ok<{ items: { kind: string; title: string; about?: { id?: string } | null }[] }>(await rest(h, ADMIN).call('needs-attention.list', {}), 'reading Needs attention').items.filter((i) => i.kind === 'channel-account-disconnected' && i.about?.id === id);
  const sends = (at: number) => h.fakes.relay.calls.slice(at).filter((c) => c.seam === 'send.facebook').map((c) => `${c.method ?? '?'}:${c.status ?? 'none'}`);
  const account = async (id: string) => ok<Account>(await rest(h, ADMIN).call('channel-accounts.get', { id }), 'reading the account');
  async function answers(network: 'facebook' | 'instagram', name: string): Promise<{ status: string; statusDetail: string | null; reached: number }> {
    const hello = fresh(`hello on ${network}`);
    expect((await h.fakes[network].receive({ account: name, from: `person-${fresh('p').slice(-8)}`, body: hello })).status).toBe(200);
    const [row] = await stored(h, hello);
    const body = fresh(`reply on ${network}`);
    const sent = ok<{ id: string }>(await rest(h, SAM).call('conversations.send', { conversationId: row?.conversation_id, body }), `replying on ${network}`);
    await settle();
    await later(h, MINUTE);
    const got = ok<{ status: string; statusDetail: string | null }>(await rest(h, SAM).call('conversations.messages.get', { id: sent.id }), 'reading the reply');
    return { status: got.status, statusDetail: got.statusDetail, reached: h.fakes[network].sent.filter((s) => s.body === body).length };
  }

  it("the first of a Page and its Instagram account to be disconnected tells the relay nothing: the connection stays live there, and the other account goes on sending", async () => {
    const p = await pair();
    expect(await sealedHandles(h, 'Acme', p.handle)).toBe(2);
    const at = h.fakes.relay.calls.length;
    const gone = await disconnect(p.page.id);
    expect(gone.ok, said(gone)).toBe(true);
    expect(signIns(at)).toEqual([]);
    expect([(await account(p.page.id)).status, (await account(p.gram.id)).status]).toEqual(['disconnected', 'healthy']);
    expect(live(p.handle, 'messaging.facebook')).toBe(true);
    expect(await sealedHandles(h, 'Acme', p.handle)).toBe(1);
    expect(await answers('instagram', p.names.gram)).toMatchObject({ reached: 1 });
  }, 300_000);

  it("regression: the last account of a sign-in to be disconnected tells the relay first: the connection ends there, the install keeps no handle, and the relay refuses the handle from then on", async () => {
    const p = await pair();
    ok(await disconnect(p.gram.id), 'disconnecting the Instagram account');
    const at = h.fakes.relay.calls.length;
    const gone = await disconnect(p.page.id);
    expect(gone.ok, said(gone)).toBe(true);
    expect(signIns(at)).toEqual(['disconnect:200']);
    expect((await account(p.page.id)).status).toBe('disconnected');
    expect(await status(p.handle)).toMatchObject({ state: 'ended', reason: 'disconnected', network: 'messaging.facebook' });
    expect(live(p.handle, 'messaging.facebook')).toBe(false);
    expect(await sealedHandles(h, 'Acme', p.handle)).toBe(0);
    const before = h.fakes.facebook.sent.length;
    const externalId = h.fakes.facebook.account(p.names.page)?.externalId ?? '';
    expect(await relaySendProvider(h.fakes.relay.connector, 'facebook', channelSendHandles('facebook')).send(message('facebook', externalId, p.handle, { subAccountId: acme() }), may)).toMatchObject({ status: 'refused', code: 'revoked' });
    expect(h.fakes.facebook.sent).toHaveLength(before);
    const again = h.fakes.relay.calls.length;
    expect((await disconnect(p.page.id)).ok).toBe(true);
    expect(signIns(again)).toEqual([]);
  }, 300_000);

  it("a Page whose connection ended at the relay waits to be connected again: its reply fails, the account reads revoked with a Needs attention item, and the next reply is refused as it is asked, saying to reconnect it, without reaching the relay", async () => {
    const p = await onePage();
    h.fakes.relay.broker.revoke(p.handle);
    const first = await answers('facebook', p.name);
    const after = await account(p.page.id);
    await settle();
    const items = (await lostItems(p.page.id)).map((i) => i.title);
    const hello = fresh('hello again');
    expect((await h.fakes.facebook.receive({ account: p.name, from: `person-${fresh('p').slice(-8)}`, body: hello })).status).toBe(200);
    const [row] = await stored(h, hello);
    const at = h.fakes.relay.calls.length;
    const second = await rest(h, SAM).call('conversations.send', { conversationId: row?.conversation_id, body: fresh('second reply') });
    await settle();
    const ours = (m: string) => /Reconnect it/.test(m) && /its sign-in was taken back/.test(m) && !/through this relay/.test(m);
    expect({ first: [first.status, first.reached], account: after.status, items, second: second.ok ? 'sent' : `${second.error.code}${ours(second.error.message) ? ', reconnect it' : `: ${second.error.message}`}`, asked: sends(at).filter((c) => c.startsWith('send:')) }).toEqual({
      first: ['failed', 0],
      account: 'revoked',
      items: [`${p.name} needs to reconnect`],
      second: 'invalid_input, reconnect it',
      asked: [],
    });
  }, 300_000);

  it("a reply the relay refuses with a 403 for the install's level, its connection live, fails with the relay's refusal and leaves the account healthy with no Needs attention item", async () => {
    const p = await onePage();
    const hello = fresh('hello on facebook');
    expect((await h.fakes.facebook.receive({ account: p.name, from: `person-${fresh('p').slice(-8)}`, body: hello })).status).toBe(200);
    const [row] = await stored(h, hello);
    await settle();
    await later(h, MINUTE);
    const body = fresh('reply refused for the level');
    const at = h.fakes.relay.calls.length;
    h.fakes.relay.refuseNext(403, 'Messaging needs an Approved install.', 1, 'level');
    let sent: { id: string };
    try {
      sent = ok<{ id: string }>(await rest(h, SAM).call('conversations.send', { conversationId: row?.conversation_id, body }), 'replying on facebook');
      await settle();
      await later(h, MINUTE);
    } finally {
      well();
    }
    const got = ok<{ status: string; statusDetail: string | null }>(await rest(h, SAM).call('conversations.messages.get', { id: sent.id }), 'reading the reply');
    await settle();
    expect({ refused: sends(at)[0], status: got.status, relay: /relay_403|Approved install/.test(got.statusDetail ?? ''), reached: h.fakes.facebook.sent.filter((s) => s.body === body).length, account: (await account(p.page.id)).status, items: (await lostItems(p.page.id)).length, live: live(p.handle, 'messaging.facebook') }).toEqual({ refused: 'send:403', status: 'failed', relay: true, reached: 0, account: 'healthy', items: 0, live: true });
  }, 300_000);

  it('whose last disconnect the relay does not answer is disconnected all the same: the install keeps no handle, and the relay, asked again a minute on and not before, ends the connection there', async () => {
    for (const [what, make, asked] of [['does not answer', () => h.fakes.relay.down(), 'disconnect:none'], ['is answered by something else', () => h.fakes.relay.garbleNext(5), 'disconnect:502']] as const) {
      const name = fresh('Leaves');
      const out = ok<{ connected: Account[] }>(await rest(h, ADMIN).call('channel-accounts.connect', { channel: 'facebook', name, credentials: { code: h.fakes.facebook.signIn({ name }) } }), 'connecting a Page');
      const id = out.connected[0]?.id ?? '';
      const handle = latest();
      const at = h.fakes.relay.calls.length;
      make();
      let gone: Outcome;
      try {
        gone = await disconnect(id);
      } finally {
        well();
      }
      expect(gone.ok ? 'disconnected' : gone.error.code, `the relay ${what}: ${said(gone)}`).toBe('disconnected');
      expect(signIns(at), what).toEqual([asked]);
      expect((await account(id)).status, what).toBe('disconnected');
      expect(await sealedHandles(h, 'Acme', handle), what).toBe(0);
      expect(live(handle, 'messaging.facebook'), what).toBe(true);
      await later(h, 50_000);
      expect(signIns(at), `${what}: 50 seconds on`).toEqual([asked]);
      await later(h, 20_000);
      expect(signIns(at), `${what}: 70 seconds on`).toEqual([asked, 'disconnect:200']);
      expect(await status(handle), what).toMatchObject({ state: 'ended', reason: 'disconnected' });
      expect(live(handle, 'messaging.facebook'), what).toBe(false);
      await later(h, 60 * MINUTE);
      expect((await disconnect(id)).ok, what).toBe(true);
      expect(ends(at), `${what}: an hour on`).toEqual([asked, 'disconnect:200']);
    }
  }, 300_000);

  it('an account signed in again after the network took its access back takes the new handle, and the earlier connection is given up at the relay', async () => {
    const name = fresh('Signed in afresh');
    const first = ok<{ connected: Account[] }>(await rest(h, ADMIN).call('channel-accounts.connect', { channel: 'facebook', name, credentials: { code: h.fakes.facebook.signIn({ name }) } }), 'connecting a Page').connected[0];
    const earlier = latest();
    expect((await h.fakes.facebook.revoke(name, 'The page removed our access.')).status).toBe(200);
    await poll(async () => ((await account(first?.id ?? '')).status === 'revoked' ? true : null), 'the account losing its connection', 30_000);
    const at = h.fakes.relay.calls.length;
    const again = await rest(h, ADMIN).call('channel-accounts.connect', { channel: 'facebook', name, credentials: { code: h.fakes.facebook.signIn({ name }) } });
    expect(again.ok, said(again)).toBe(true);
    const now = latest();
    expect(now).not.toBe(earlier);
    expect(signIns(at)).toEqual(['start:200', 'finish:200', 'disconnect:200']);
    expect([live(earlier, 'messaging.facebook'), live(now, 'messaging.facebook')]).toEqual([false, true]);
    expect([await sealedHandles(h, 'Acme', earlier), await sealedHandles(h, 'Acme', now)]).toEqual([0, 1]);
    expect((await account(first?.id ?? '')).status).toBe('healthy');
    expect(await answers('facebook', name)).toMatchObject({ reached: 1 });
  }, 300_000);
});

interface SocialAccount {
  id: string;
  name: string;
  status: string;
}
interface Post {
  id: string;
  status: string;
  targets: { accountId: string; status: string; reason: string | null }[];
}

describe('social accounts of one sign-in', () => {
  const fake = () => h.fakes.marketing.social;
  async function pair(): Promise<{ accounts: SocialAccount[]; refs: string[]; handle: string }> {
    const refs = [fake().account({ name: fresh('Shared one') }).ref, fake().account({ name: fresh('Shared two') }).ref];
    const accounts = ok<{ accounts: SocialAccount[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network: 'fake-social', code: fake().approve(refs).code }), 'connecting two pages in one sign-in').accounts;
    return { accounts, refs, handle: latest() };
  }
  const disconnect = (id: string) => rest(h, ADMIN).call('social-accounts.disconnect', { id });
  const account = async (id: string) => ok<SocialAccount>(await rest(h, ADMIN).call('social-accounts.get', { id }), 'reading the account');
  async function posts(accountId: string, ref: string): Promise<{ target: string; reason: string | null; onNetwork: number }> {
    const text = fresh('Fresh bread');
    const post = ok<Post>(await rest(h, SAM).call('social.posts.create', { accountIds: [accountId], text }), 'drafting a post');
    ok(await rest(h, SAM).call('social.posts.publish', { id: post.id }), 'publishing it');
    await later(h, MINUTE);
    const out = ok<Post>(await rest(h, SAM).call('social.posts.get', { id: post.id }), 'reading the post');
    return { target: out.targets[0]?.status ?? '', reason: out.targets[0]?.reason ?? null, onNetwork: fake().posts(ref).filter((p) => p.text === text).length };
  }

  it('regression: the first of two social accounts of one sign-in to be disconnected tells the relay nothing, and the second goes on posting', async () => {
    const p = await pair();
    const [first, second] = p.accounts;
    expect(await sealedHandles(h, 'Acme', p.handle)).toBe(2);
    const at = h.fakes.relay.calls.length;
    const gone = await disconnect(first?.id ?? '');
    expect(gone.ok, said(gone)).toBe(true);
    expect(signIns(at)).toEqual([]);
    expect(live(p.handle, 'social.fake-social')).toBe(true);
    expect([(await account(first?.id ?? '')).status, (await account(second?.id ?? '')).status]).toEqual(['disconnected', 'connected']);
    expect(await posts(second?.id ?? '', p.refs[1] ?? '')).toEqual({ target: 'published', reason: null, onNetwork: 1 });
    expect((await account(second?.id ?? '')).status).toBe('connected');
  }, 300_000);

  it('the last social account of a sign-in to be disconnected tells the relay: the connection ends there, the install keeps no handle, and the relay refuses the handle from then on', async () => {
    const p = await pair();
    const [first, second] = p.accounts;
    ok(await disconnect(first?.id ?? ''), 'disconnecting the first');
    const at = h.fakes.relay.calls.length;
    const gone = await disconnect(second?.id ?? '');
    expect(gone.ok, said(gone)).toBe(true);
    expect(signIns(at)).toEqual(['disconnect:200']);
    expect((await account(second?.id ?? '')).status).toBe('disconnected');
    expect(await status(p.handle)).toMatchObject({ state: 'ended', reason: 'disconnected', network: 'social.fake-social' });
    expect(live(p.handle, 'social.fake-social')).toBe(false);
    expect(await sealedHandles(h, 'Acme', p.handle)).toBe(0);
    const refused = await h.fakes.relay.connector.seam(socialSeam('fake-social')).posts(p.handle, p.refs[1] ?? '').then(() => null, (error: unknown) => error);
    expect(refused).toBeInstanceOf(RelayRefusal);
    expect((refused as RelayRefusal).status).toBe(403);
  }, 300_000);

  it('whose last disconnect the relay does not answer is disconnected all the same and keeps no handle: the relay, asked again a minute on and not before, ends the connection there', async () => {
    const made = fake().account({ name: fresh('Leaves') });
    const one = ok<{ accounts: SocialAccount[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network: 'fake-social', code: made.code }), 'connecting a page').accounts[0];
    const handle = latest();
    const at = h.fakes.relay.calls.length;
    h.fakes.relay.down();
    let gone: Outcome;
    try {
      gone = await disconnect(one?.id ?? '');
    } finally {
      well();
    }
    expect(gone.ok, said(gone)).toBe(true);
    expect(signIns(at)).toEqual(['disconnect:none']);
    expect((await account(one?.id ?? '')).status).toBe('disconnected');
    expect(await sealedHandles(h, 'Acme', handle)).toBe(0);
    expect(live(handle, 'social.fake-social')).toBe(true);
    await later(h, 50_000);
    expect(signIns(at), '50 seconds on').toEqual(['disconnect:none']);
    await later(h, 20_000);
    expect(signIns(at), '70 seconds on').toEqual(['disconnect:none', 'disconnect:200']);
    expect(await status(handle)).toMatchObject({ state: 'ended', reason: 'disconnected' });
    expect(live(handle, 'social.fake-social')).toBe(false);
    await later(h, 60 * MINUTE);
    expect((await disconnect(one?.id ?? '')).ok).toBe(true);
    expect(ends(at), 'an hour on').toEqual(['disconnect:none', 'disconnect:200']);
  }, 300_000);

  it("regression: a social account's disconnect the relay does not answer, or answers with something else, was an internal error: it is disconnected, nothing unexpected is logged, and the relay ends the connection when it is asked again", async () => {
    for (const [what, make, asked] of [['does not answer', () => h.fakes.relay.down(), 'disconnect:none'], ['is answered by something else', () => h.fakes.relay.garbleNext(5), 'disconnect:502']] as const) {
      const made = fake().account({ name: fresh('Says nothing') });
      const one = ok<{ accounts: SocialAccount[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network: 'fake-social', code: made.code }), 'connecting a page').accounts[0];
      const handle = latest();
      const unexpected = h.unexpectedErrors.length;
      const at = h.fakes.relay.calls.length;
      make();
      let gone: Outcome;
      try {
        gone = await disconnect(one?.id ?? '');
      } finally {
        well();
      }
      expect(gone.ok ? 'disconnected' : gone.error.code, `the relay ${what}: ${said(gone)}`).toBe('disconnected');
      expect(signIns(at), what).toEqual([asked]);
      expect((await account(one?.id ?? '')).status, what).toBe('disconnected');
      expect(await sealedHandles(h, 'Acme', handle), what).toBe(0);
      await later(h, 70_000);
      expect(signIns(at), `${what}: 70 seconds on`).toEqual([asked, 'disconnect:200']);
      expect(live(handle, 'social.fake-social'), what).toBe(false);
      expect(h.unexpectedErrors.slice(unexpected), what).toEqual([]);
    }
  }, 300_000);

  it('regression: a social account signed in again takes the new handle and gives its earlier one up at the relay, and goes on posting; one of two accounts of a sign-in signed in again leaves the earlier handle to the other, which gives it up when it signs in again too', async () => {
    const made = fake().account({ name: fresh('Signed in afresh') });
    const one = ok<{ accounts: SocialAccount[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network: 'fake-social', code: made.code }), 'connecting a page').accounts[0];
    const earlier = latest();
    const at = h.fakes.relay.calls.length;
    const again = ok<{ accounts: SocialAccount[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network: 'fake-social', code: fake().approve([made.ref]).code }), 'signing in again').accounts[0];
    const now = latest();
    expect(now).not.toBe(earlier);
    expect([again?.id, again?.status]).toEqual([one?.id, 'connected']);
    expect([await sealedHandles(h, 'Acme', earlier), await sealedHandles(h, 'Acme', now)]).toEqual([0, 1]);
    expect(signIns(at)).toEqual(['start:200', 'finish:200', 'disconnect:200']);
    expect([live(earlier, 'social.fake-social'), live(now, 'social.fake-social')]).toEqual([false, true]);
    expect(await status(earlier)).toMatchObject({ state: 'ended', reason: 'disconnected' });
    expect(await posts(one?.id ?? '', made.ref)).toEqual({ target: 'published', reason: null, onNetwork: 1 });

    const p = await pair();
    const [first, second] = p.accounts;
    const mark = h.fakes.relay.calls.length;
    ok(await rest(h, ADMIN).call('social-accounts.connect', { network: 'fake-social', code: fake().approve([p.refs[0] ?? '']).code }), 'the first signing in again');
    const firsts = latest();
    expect(signIns(mark)).toEqual(['start:200', 'finish:200']);
    expect([live(p.handle, 'social.fake-social'), await sealedHandles(h, 'Acme', p.handle), await sealedHandles(h, 'Acme', firsts)]).toEqual([true, 1, 1]);
    expect(await posts(second?.id ?? '', p.refs[1] ?? '')).toEqual({ target: 'published', reason: null, onNetwork: 1 });
    expect(await posts(first?.id ?? '', p.refs[0] ?? '')).toEqual({ target: 'published', reason: null, onNetwork: 1 });
    const last = h.fakes.relay.calls.length;
    ok(await rest(h, ADMIN).call('social-accounts.connect', { network: 'fake-social', code: fake().approve([p.refs[1] ?? '']).code }), 'the second signing in again');
    expect(signIns(last)).toEqual(['start:200', 'finish:200', 'disconnect:200']);
    expect([live(p.handle, 'social.fake-social'), live(firsts, 'social.fake-social'), live(latest(), 'social.fake-social')]).toEqual([false, true, true]);
    expect(await sealedHandles(h, 'Acme', p.handle)).toBe(0);
  }, 300_000);
});

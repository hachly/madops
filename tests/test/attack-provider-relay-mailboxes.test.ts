// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { GMAIL_SEND_NETWORK, relayMailboxes, type MailboxService, type MailboxSignIn } from '@mados/email';
import type { SendRequest } from '@mados/engine';
import { DIRECTION_VERSION, handleOf, relaySignIn } from '@mados/relay';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness, type Outcome } from '../src/index.ts';
import { ADMIN, OWNER, defaultSender, ok, rest, stamp } from './attack-mail-sync.ts';
import { signInState } from './attack-email.ts';
import { MAILBOX_RETURN, calendarWorld, mail, type CalendarWorld } from './attack-provider-relay-calendars.ts';
import { ACME, BIRCH, KEY_A, KEY_B, OTHER, RELAY, T0, holdsToken, may, storedAs } from './attack-provider-relay-sign-in.ts';

const NOT_YOURS = `A connection this call names is not one this install made through this relay for ${GMAIL_SEND_NETWORK}.`;
const NO_HANDLE = 'This call names no connection made through this relay.';
const STATE_REFUSED = "the sign-in's state is missing, expired or not from this sign-in; start connecting again from its link.";

function ownService() {
  const asked: string[] = [];
  const service: MailboxService = {
    name: 'mailbox',
    signIn(provider, credentials) {
      asked.push(`signIn:${provider}:${'code' in credentials ? credentials.code : credentials.host}`);
      return Promise.resolve<MailboxSignIn>({ ok: true, address: 'sam@acme.example', credentialRef: `cred_ms_${asked.length}` });
    },
    signInLink(provider) {
      asked.push(`signInLink:${provider}`);
      return Promise.resolve({ url: `https://accounts.${provider}.example/consent`, sendOnly: false });
    },
    release(ref) {
      asked.push(`release:${ref}`);
      return Promise.resolve();
    },
    changes(ref) {
      asked.push(`changes:${ref}`);
      return Promise.resolve({ ok: false, reason: 'revoked' });
    },
    reconcile() {
      asked.push('reconcile');
      return Promise.resolve();
    },
  };
  return { asked, service };
}

function mailboxesOf(a: ReturnType<CalendarWorld['install']>, own: MailboxService | null, through: { on: boolean }): MailboxService {
  let made = 0;
  return relayMailboxes({
    own,
    through: () => through.on,
    state: (place, _origin, userId) => `st.${place.subAccountId}.${userId}.${++made}`,
    checkState: (state, place, userId) => state.startsWith(`st.${place.subAccountId}.${userId}.`),
    redirectUri: MAILBOX_RETURN,
    start: (input) => a.signIn.start(input),
    finish: (code, state) => a.signIn.finish({ code, state }),
    disconnect: (handle) => a.signIn.disconnect({ handle }),
  });
}

const SAM_AT = { accountId: 'account_of_install_a', subAccountId: ACME, userId: 'user-sam' };

async function connectedGmail(w: CalendarWorld, mailboxes: MailboxService, address = 'sam@acme.example') {
  const person = w.mail.signIn(address);
  const link = await mailboxes.signInLink?.('gmail', SAM_AT, 'https://app.install-a.example');
  const { back } = await w.open(link?.url ?? '', person.code);
  const signed = await mailboxes.signIn('gmail', { code: back?.searchParams.get('code') ?? '', state: back?.searchParams.get('state') ?? '' }, SAM_AT);
  return { person, link, back, signed, handle: w.broker.directions.at(-1)?.handle ?? '' };
}

describe('a Gmail mailbox through the relay, from the sign-in link to a send', () => {
  it("the sign-in link is the relay's page for that Sub-account and User, and says the mailbox only sends; the sign-in answers the mailbox's address, the handle marked as a relay's where its credential reference goes, and the direction; a send carries the handle, Gmail is asked with the token, and the install hears no token", async () => {
    const w = calendarWorld();
    const a = w.install();
    const own = ownService();
    const mailboxes = mailboxesOf(a, own.service, { on: true });
    const { person, link, back, signed, handle } = await connectedGmail(w, mailboxes);
    const page = new URL(link?.url ?? '');
    expect([link?.sendOnly, page.origin, page.searchParams.get('state'), page.searchParams.get('redirect_uri')]).toEqual([true, RELAY, 'st.sub_acme.user-sam.1', MAILBOX_RETURN]);
    expect(w.sent[0]?.call).toEqual({ seam: 'relay.sign-in', method: 'start', args: [{ network: GMAIL_SEND_NETWORK, subAccountId: ACME, returnTo: MAILBOX_RETURN, state: 'st.sub_acme.user-sam.1', user: 'user-sam' }], subAccountId: ACME });
    expect([`${back?.origin ?? ''}${back?.pathname ?? ''}`, back?.searchParams.get('state')]).toEqual([MAILBOX_RETURN, 'st.sub_acme.user-sam.1']);
    expect(signed).toEqual({ ok: true, address: 'sam@acme.example', credentialRef: storedAs(handle), direction: { version: DIRECTION_VERSION, givenAt: new Date(T0).toISOString() } });
    expect(own.asked).toEqual([]);
    const first = mail(handle, ACME);
    expect(await a.mailbox.send(first, may)).toEqual({ status: 'sent', providerId: 'gmail-1' });
    expect(w.mail.sent).toEqual([{ ...first, account: person.token }]);
    expect(w.sent.at(-1)).toEqual({ key: 'rk_a', id: `send.mailbox:${first.ref}`, call: { seam: 'send.mailbox', method: 'send', args: [first, { timeoutMs: 10_000 }], subAccountId: ACME }, status: 200 });
    expect(await a.mailbox.send(first, may)).toEqual({ status: 'sent', providerId: 'gmail-1' });
    expect(await a.mailbox.lookup(first.ref)).toEqual({ providerId: 'gmail-1' });
    expect(w.mail.sent).toHaveLength(1);
    expect(holdsToken(w.heard.join('\n'), w.tokens())).toEqual([]);
  });

  it("a mailbox's handle used where it does not belong is refused with 403 and Gmail is asked nothing: by another install, for another Sub-account of the same install, a calendar's handle, the token itself, and a send that names no handle; it still sends where it belongs", async () => {
    const w = calendarWorld();
    const a = w.install(KEY_A);
    const b = w.install(KEY_B);
    const { handle, person } = await connectedGmail(w, mailboxesOf(a, null, { on: true }));
    const calendar = await w.signedIn(a, 'calendar.google', ACME, w.google.signIn('Sam').code, 'user-sam');
    const reached = w.reached();
    const refused = { status: 'refused', reason: NOT_YOURS, code: 'relay_403' };
    expect(await b.mailbox.send(mail(handle, OTHER), may)).toEqual(refused);
    expect(await b.mailbox.send(mail(handle, ACME), may)).toEqual(refused);
    expect(await a.mailbox.send(mail(handle, BIRCH), may)).toEqual(refused);
    expect(await a.mailbox.send(mail(calendar.handle, ACME), may)).toEqual(refused);
    expect(await a.mailbox.send(mail(person.token, ACME), may)).toEqual(refused);
    expect(await a.mailbox.send(mail(storedAs(handle), ACME), may)).toEqual(refused);
    const nameless: SendRequest = mail(handle, ACME);
    delete nameless.account;
    expect(await a.mailbox.send(nameless, may)).toEqual({ status: 'refused', reason: NO_HANDLE, code: 'relay_403' });
    expect(w.reached()).toBe(reached);
    expect(holdsToken(w.heard.join('\n'), w.tokens())).toEqual([]);
    expect(await a.mailbox.send(mail(handle, ACME), may)).toEqual({ status: 'sent', providerId: 'gmail-1' });
    expect(w.mail.sent.map((s) => s.account)).toEqual([person.token]);
  });

  it("a new Gmail sign-in goes through the relay while the relay serves it and through the server's own service once it does not; a mailbox stays with whichever signed it in; Outlook, IMAP and the reading of every mailbox are the server's own service's, and the relay is asked nothing of them", async () => {
    const w = calendarWorld();
    const a = w.install();
    const own = ownService();
    const through = { on: true };
    const mailboxes = mailboxesOf(a, own.service, through);
    const { signed, handle } = await connectedGmail(w, mailboxes);
    expect(signed).toMatchObject({ ok: true, credentialRef: storedAs(handle) });
    const sent = w.sent.length;
    expect(await mailboxes.signInLink?.('outlook', SAM_AT, null)).toEqual({ url: 'https://accounts.outlook.example/consent', sendOnly: false });
    expect(await mailboxes.signIn('outlook', { code: 'outlook-code' }, SAM_AT)).toMatchObject({ ok: true, credentialRef: 'cred_ms_2' });
    expect(await mailboxes.signIn('imap', { host: 'imap.example.com', port: 993, username: 'sam', password: 'a long pass phrase' }, SAM_AT)).toMatchObject({ ok: true, credentialRef: 'cred_ms_3' });
    await mailboxes.changes?.('cred_ms_2', null);
    await mailboxes.reconcile?.();
    expect(own.asked).toEqual(['signInLink:outlook', 'signIn:outlook:outlook-code', 'signIn:imap:imap.example.com', 'changes:cred_ms_2', 'reconcile']);
    expect(w.sent.length).toBe(sent);
    through.on = false;
    expect(await mailboxes.signInLink?.('gmail', SAM_AT, null)).toEqual({ url: 'https://accounts.gmail.example/consent', sendOnly: false });
    expect(await mailboxes.signIn('gmail', { code: 'gmail-own-code' }, SAM_AT)).toMatchObject({ ok: true, credentialRef: 'cred_ms_7' });
    expect(w.sent.length).toBe(sent);
    await mailboxes.release?.('cred_ms_7');
    expect(own.asked.at(-1)).toBe('release:cred_ms_7');
    await mailboxes.release?.(storedAs(handle));
    expect(own.asked.at(-1)).toBe('release:cred_ms_7');
    expect(await a.signIn.status({ handle })).toMatchObject({ state: 'ended', reason: 'disconnected' });
    const alone = mailboxesOf(a, null, { on: false });
    expect(await alone.signInLink?.('gmail', SAM_AT, null)).toBeNull();
    expect(await alone.signIn('gmail', { code: 'any', state: 'st.sub_acme.user-sam.9' }, SAM_AT)).toEqual({ ok: false, reason: 'mailbox sign-in is not set up on this server.' });
    expect(holdsToken(w.heard.join('\n'), w.tokens())).toEqual([]);
  });
});

const SAM = 'Sam';
const KIM = 'Kim';
const INSTALL = 'install_harness';
const BALANCE = "This install's relay balance cannot cover the call.";
const LEVEL = "send.mailbox needs an Approved install, and this one is Instant. The install's Owner applies for Approved at https://relay.harness.example/account.";
const CALLBACK = 'https://hooks.harness.example/mailboxes/callback/gmail';
const STAFF = 'Admin of Harbor';

interface Mailbox {
  id: string;
  ownerId: string;
  provider: string;
  address: string;
  status: string;
  statusReason: string | null;
  sendOnly: boolean;
}
interface Message {
  id: string;
  status: string;
  statusDetail: string | null;
  mailboxId?: string | null;
}
interface Item {
  id: string;
  kind: string;
  title: string;
}

let h: Harness;

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true, relay: { mailboxes: true } });
  await defaultSender(h);
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const said = (o: Outcome): string => (o.ok ? `ok ${JSON.stringify(o.data).slice(0, 500)}` : `refused ${o.error.code}: ${o.error.message} ${JSON.stringify(o.error.fields ?? [])}`);
const codeOf = (o: Outcome): string => (o.ok ? 'ok' : o.error.code);
const directions = () => h.fakes.relay.broker.directions;
const relayed = (at: number) => h.fakes.relay.calls.slice(at).map((c) => `${c.seam ?? 'page'}.${c.method ?? 'open'}:${c.status ?? 'none'}`);
const mark = () => h.fakes.relay.calls.length;
const address = (who: string) => `${who.toLowerCase().replace(/[^a-z]/g, '')}.${stamp()}@gmail.example`;
function well(): void {
  h.fakes.relay.down(false);
  h.fakes.relay.garbleNext(0);
  h.fakes.relay.loseNext(0);
  h.fakes.relay.refuseNext(402, '', 0);
}
const settle = async () => {
  await h.engine?.settle();
  await new Promise((resolve) => setTimeout(resolve, 200));
  await h.engine?.settle();
};

async function linkFor(who: string, subAccount = 'Acme'): Promise<{ url: string; state: string; sendOnly: boolean }> {
  const link = ok<{ available: boolean; url: string | null; sendOnly: boolean }>(await rest(h, who, subAccount).call('mailboxes.sign-in-link', { provider: 'gmail' }), `${who} asking for Gmail's sign-in link`);
  if (!link.available || link.url === null) throw new Error(`${who} was offered no Gmail sign-in link`);
  return { url: link.url, state: new URL(link.url).searchParams.get('state') ?? '', sendOnly: link.sendOnly };
}

async function signedInAt(url: string, mailbox: string): Promise<{ to: string; code: string | null; state: string | null; error: string | null }> {
  const response = await h.fakes.relay.fetch(new Request(`${url}&code=${encodeURIComponent(`gmail-send:${mailbox}`)}`));
  const back = new URL(response.headers.get('location') ?? 'https://none.invalid/');
  return { to: `${back.origin}${back.pathname}`, code: back.searchParams.get('code'), state: back.searchParams.get('state'), error: back.searchParams.get('error') };
}

async function row(id: string): Promise<{ ref: string | null; status: string; synced: boolean; cursor: string | null }> {
  const { rows } = await h.pools.admin.query<{ credential_ref: string | null; status: string; last_sync_at: Date | null; sync_cursor: string | null }>('SELECT credential_ref, status, last_sync_at, sync_cursor FROM email_mailboxes WHERE id = $1', [id]);
  const found = rows[0];
  if (!found) throw new Error(`no mailbox ${id}`);
  return { ref: found.credential_ref, status: found.status, synced: found.last_sync_at !== null, cursor: found.sync_cursor };
}

const connectWith = (who: string, credentials: Record<string, unknown>, subAccount = 'Acme') => rest(h, who, subAccount).call('mailboxes.connect', { provider: 'gmail', credentials });

async function connect(who: string, mailbox = address(who)): Promise<Mailbox & { handle: string }> {
  const link = await linkFor(who);
  const back = await signedInAt(link.url, mailbox);
  const made = ok<Mailbox>(await connectWith(who, { code: back.code, state: back.state }), `${who} connecting ${mailbox}`);
  const handle = handleOf((await row(made.id)).ref);
  if (handle === null) throw new Error(`${mailbox} keeps no handle of a relay's: ${(await row(made.id)).ref ?? 'nothing'}`);
  return { ...made, handle };
}

const mine = async (who: string): Promise<Mailbox[]> => ok<{ mailboxes: Mailbox[] }>(await rest(h, who).call('mailboxes.list', {}), `listing ${who}'s mailboxes`).mailboxes.filter((m) => m.status !== 'disconnected' && m.ownerId === h.world.user(who).id);

async function none(who: string): Promise<void> {
  well();
  for (const held of await mine(who)) ok(await rest(h, who).call('mailboxes.disconnect', { id: held.id }), `disconnecting ${held.address}`);
  await settle();
}

async function fresh(who: string): Promise<Mailbox & { handle: string }> {
  await none(who);
  return connect(who);
}

const ended = async (handle: string) => (await relaySignIn(h.fakes.relay.connector).status({ handle })).state === 'ended';

async function writes(who: string): Promise<{ id: string; subject: string; mailboxId: string | null }> {
  const contact = ok<{ id: string }>(await rest(h, OWNER).call('contacts.create', { firstName: 'Bob', email: `bob.${stamp()}@example.com` }), 'adding a Contact');
  const subject = `Your table ${stamp()}`;
  const from = (await mine(who))[0]?.address;
  const sent = ok<Message>(await rest(h, who).call('conversations.send', { contactId: contact.id, channel: 'email', ...(from ? { from } : {}), subject, body: subject }), `${who} writing to the Contact from their mailbox`);
  return { id: sent.id, subject, mailboxId: sent.mailboxId ?? null };
}
const message = async (id: string, who = SAM) => ok<Message>(await rest(h, who).call('conversations.messages.get', { id }), 'reading the message');
const taken = (subject: string) => h.fakes.relay.gmailSent.filter((request) => JSON.stringify(request).includes(subject));
const sends = (at: number) => relayed(at).filter((c) => c.startsWith('send.mailbox.'));

async function eventually(done: () => boolean | Promise<boolean>, what: string, minutes = 20): Promise<void> {
  await settle();
  for (let n = 0; n < minutes && !(await done()); n++) {
    await h.clock.advance(60_000);
    await settle();
  }
  if (!(await done())) throw new Error(`${what}: not after ${minutes} minutes`);
}

async function eventsOf(type: string, id: string): Promise<Record<string, unknown>[]> {
  const { rows } = await h.pools.admin.query<{ data: Record<string, unknown> }>("SELECT data FROM outbox_events WHERE kind = 'business' AND event_type = $1 AND data::text LIKE '%' || $2 || '%' ORDER BY seq", [type, id]);
  return rows.map((r) => r.data);
}

async function attention(): Promise<Item[]> {
  const lists = [
    ok<{ items: Item[] }>(await rest(h, ADMIN).call('needs-attention.list', {}), "Acme's Admin reading Needs attention").items,
    ok<{ items: Item[] }>(await rest(h, OWNER, null).call('needs-attention.list', { wholeAccount: true }), "Harbor's Owner reading Needs attention").items,
  ];
  return [...new Map(lists.flat().map((item) => [item.id, item])).values()];
}

describe('a Gmail mailbox that only sends', () => {
  it("the sign-in link is the relay's page and says the mailbox only sends; the code it hands back connects the mailbox with its state; an email goes from that mailbox through the relay, once; and the install asks Gmail nothing itself: no sign-in, no watch, no sync, then or later", async () => {
    await none(SAM);
    const gmail = h.fakes.gmail.requests.length;
    const held = h.fakes.mailbox.connections.length;
    const at = mark();
    const before = directions().length;
    const mailbox = address(SAM);
    const link = await linkFor(SAM);
    const page = new URL(link.url);
    expect([link.sendOnly, page.origin, page.searchParams.get('redirect_uri'), link.state.length > 20]).toEqual([true, new URL(h.fakes.relay.url).origin, CALLBACK, true]);
    const back = await signedInAt(link.url, mailbox);
    expect(back).toEqual({ to: CALLBACK, code: expect.stringMatching(/^[\w-]{20,}$/) as string, state: link.state, error: null });
    const made = ok<Mailbox>(await connectWith(SAM, { code: back.code, state: back.state }), 'Sam connecting his Gmail');
    expect([made.provider, made.address, made.status, made.ownerId]).toEqual(['gmail', mailbox, 'connected', h.world.user(SAM).id]);
    const direction = directions().at(-1);
    expect(directions().slice(before).map((d) => [d.network, d.installId, d.subAccountId, d.accounts.map((a) => a.ref)])).toEqual([[GMAIL_SEND_NETWORK, INSTALL, h.world.subAccount('Acme').id, [mailbox]]]);
    expect((await row(made.id)).ref).toBe(storedAs(direction?.handle ?? ''));
    expect(relayed(at)).toEqual(['relay.sign-in.start:200', 'page.open:302', 'relay.sign-in.finish:200']);
    const email = await writes(SAM);
    expect(email.mailboxId).toBe(made.id);
    await eventually(() => taken(email.subject).length > 0, "the email reaching the relay's Gmail");
    expect(taken(email.subject).map((request) => [request.channel, request.account])).toEqual([['mailbox', mailbox]]);
    expect(sends(at)).toEqual(['send.mailbox.send:200']);
    await eventually(async () => (await message(email.id)).status !== 'queued' && (await message(email.id)).status !== 'sending', 'the message settled');
    expect((await message(email.id)).status).toMatch(/sent|delivered/);
    await h.clock.advance(3 * 3_600_000);
    await settle();
    expect([h.fakes.gmail.requests.length, h.fakes.mailbox.connections.length]).toEqual([gmail, held]);
    expect(await row(made.id)).toEqual({ ref: storedAs(direction?.handle ?? ''), status: 'connected', synced: false, cursor: null });
    expect(taken(email.subject)).toHaveLength(1);
    expect(relayed(at).filter((c) => !c.startsWith('relay.sign-in.') && !c.startsWith('relay.install.') && !c.startsWith('page.') && !c.startsWith('send.mailbox.'))).toEqual([]);
  }, 600_000);

  it("every other mailbox stays the server's own: Outlook is offered Microsoft's own page, not the relay's, connects with its consent and that page's state, synced by the server's own service, and the relay is asked nothing", async () => {
    const at = mark();
    const before = directions().length;
    const link = ok<{ available: boolean; url: string | null; sendOnly: boolean }>(await rest(h, KIM).call('mailboxes.sign-in-link', { provider: 'outlook' }), "asking for Outlook's sign-in link");
    const page = link.url === null ? null : new URL(link.url);
    expect({ available: link.available, host: page?.host ?? null, sendOnly: link.sendOnly }).toEqual({ available: true, host: 'login.microsoftonline.com', sendOnly: false });
    const mailbox = `kim.${stamp()}@outlook.example`;
    const made = await rest(h, KIM).call('mailboxes.connect', { provider: 'outlook', credentials: { code: h.fakes.outlook.consent(mailbox), state: page?.searchParams.get('state') ?? '' } });
    expect(codeOf(made), said(made)).toBe('ok');
    const box = ok<Mailbox>(made, 'Kim connecting Outlook');
    expect([box.provider, box.address, box.status]).toEqual(['outlook', mailbox, 'connected']);
    expect(handleOf((await row(box.id)).ref)).toBeNull();
    expect((await row(box.id)).ref).toMatch(/^cred_ms_/);
    expect(relayed(at)).toEqual([]);
    expect(directions().length).toBe(before);
    ok(await rest(h, KIM).call('mailboxes.disconnect', { id: box.id }), 'Kim disconnecting Outlook');
    await settle();
    expect(relayed(at)).toEqual([]);
  }, 300_000);

  it('regression: a send-only mailbox read as syncing for ever in mailboxes.sync-status: it reads send-only, with nothing waiting', async () => {
    const box = await fresh(SAM);
    const status = ok<{ state: string; backlog: number }>(await rest(h, SAM).call('mailboxes.sync-status', { id: box.id }), 'reading the sync state');
    expect([status.state, status.backlog]).toEqual(['send-only', 0]);
  }, 300_000);

  it("regression: a send-only mailbox was listed exactly as one that is read: mailboxes.list and connect's answer say sendOnly for it, not for an Outlook mailbox, and not once it is disconnected", async () => {
    const box = await fresh(SAM);
    const listed = (await mine(SAM)).find((m) => m.id === box.id);
    const outlook = ok<Mailbox>(await rest(h, KIM).call('mailboxes.connect', { provider: 'outlook', credentials: { code: h.fakes.outlook.consent(`kim.${stamp()}@outlook.example`), state: await signInState(rest(h, KIM), 'outlook') } }), 'Kim connecting Outlook');
    const gone = ok<Mailbox>(await rest(h, SAM).call('mailboxes.disconnect', { id: box.id }), 'Sam disconnecting Gmail');
    ok(await rest(h, KIM).call('mailboxes.disconnect', { id: outlook.id }), 'Kim disconnecting Outlook');
    expect({ connected: box.sendOnly, listed: listed?.sendOnly, outlook: outlook.sendOnly, disconnected: gone.sendOnly }).toEqual({ connected: true, listed: true, outlook: false, disconnected: false });
  }, 300_000);
});

describe("the sign-in's state", () => {
  it("a code connects only with a state made for the User and Sub-account that ask: none, another User's, another Sub-account's, a changed one, an hour-old one and the pair in another User's hands are each refused in the same words, and the relay is asked only to spend the code, so it is good for nobody after; a code of Gmail's own consent is refused by the relay; nothing is connected and Gmail is asked nothing; and a new sign-in's code and state again connect nothing more", async () => {
    await none(SAM);
    await none(KIM);
    const gmail = h.fakes.gmail.requests.length;
    const before = directions().length;
    const mailbox = address(SAM);
    const old = await linkFor(SAM);
    await h.clock.advance(61 * 60_000);
    const sams = await linkFor(SAM);
    const kims = await linkFor(KIM);
    const birch = await linkFor('Birch Admin', 'Birch');
    const back = await signedInAt(sams.url, mailbox);
    expect([back.state, back.code !== null]).toEqual([sams.state, true]);
    const handle = directions().at(-1)?.handle ?? '';
    const at = mark();
    const tries: [string, string, Record<string, unknown>][] = [
      ['no state', SAM, { code: back.code }],
      ["another User's state", SAM, { code: back.code, state: kims.state }],
      ["another Sub-account's state", SAM, { code: back.code, state: birch.state }],
      ['a state changed after it was made', SAM, { code: back.code, state: `${sams.state.slice(0, -3)}${sams.state.endsWith('AAA') ? 'BBB' : 'AAA'}` }],
      ['a state an hour old', SAM, { code: back.code, state: old.state }],
      ["his code and state in another User's hands", KIM, { code: back.code, state: back.state }],
    ];
    const heard: string[] = [];
    for (const [what, who, credentials] of tries) {
      const outcome = await connectWith(who, credentials);
      expect(codeOf(outcome), `${what}: ${said(outcome)}`).toBe('invalid_input');
      heard.push(said(outcome));
    }
    expect([...new Set(heard)]).toHaveLength(1);
    expect(heard[0]).toContain(STATE_REFUSED);
    expect(relayed(at)).toEqual(tries.map(() => 'relay.sign-in.finish:200'));
    expect(await ended(handle)).toBe(true);
    const spent = await connectWith(SAM, { code: back.code, state: back.state });
    expect(codeOf(spent), said(spent)).toBe('invalid_input');
    const own = h.fakes.gmail.consent(mailbox);
    const bare = await connectWith(SAM, { code: own });
    expect(codeOf(bare), said(bare)).toBe('invalid_input');
    expect(said(bare)).toBe(heard[0]);
    const dressed = await connectWith(SAM, { code: own, state: sams.state });
    expect(codeOf(dressed), said(dressed)).toBe('invalid_input');
    expect([(await mine(SAM)).length, (await mine(KIM)).length, directions().length, h.fakes.gmail.requests.length]).toEqual([0, 0, before + 1, gmail]);
    expect(said(dressed)).toContain('This sign-in can no longer be finished: its code was used, refused here or is more than 10 minutes old. Start again from its link.');
    const fresh = await signedInAt((await linkFor(SAM)).url, mailbox);
    const made = ok<Mailbox>(await connectWith(SAM, { code: fresh.code, state: fresh.state }), 'Sam connecting with his code and its state');
    const kept = await row(made.id);
    const again = await connectWith(SAM, { code: fresh.code, state: fresh.state });
    expect(codeOf(again), said(again)).toBe('ok');
    expect([ok<Mailbox>(again, 'the same connect again').id, await row(made.id)]).toEqual([made.id, kept]);
    expect([(await mine(SAM)).map((m) => m.address), (await mine(KIM)).length, directions().length, h.fakes.gmail.requests.length]).toEqual([[mailbox], 0, before + 2, gmail]);
    expect(relayed(at).filter((c) => c.startsWith('relay.sign-in.disconnect'))).toEqual([]);
  }, 300_000);

  it("regression: a relay's code connects only with the state its link carried: Kim with Sam's code and a state of her own is refused, the code is spent and its connection ended at the relay, so neither Kim nor Sam connects with it after; and nothing is connected for anyone", async () => {
    await none(SAM);
    await none(KIM);
    const before = directions().length;
    const gmail = h.fakes.gmail.requests.length;
    const mailbox = address(SAM);
    const sams = await linkFor(SAM);
    const back = await signedInAt(sams.url, mailbox);
    expect(back.state).toBe(sams.state);
    const handle = directions().at(-1)?.handle ?? '';
    expect(directions().length).toBe(before + 1);
    const kims = await linkFor(KIM);
    const stolen = await connectWith(KIM, { code: back.code, state: kims.state });
    expect(codeOf(stolen), said(stolen)).toBe('invalid_input');
    expect(said(stolen)).toContain('can no longer be finished');
    expect(await ended(handle)).toBe(true);
    const sam = await connectWith(SAM, { code: back.code, state: back.state });
    expect(codeOf(sam), said(sam)).not.toBe('ok');
    const again = await connectWith(KIM, { code: back.code, state: kims.state });
    expect(codeOf(again), said(again)).not.toBe('ok');
    expect([(await mine(SAM)).length, (await mine(KIM)).length, directions().length, h.fakes.gmail.requests.length]).toEqual([0, 0, before + 1, gmail]);
  }, 300_000);

  it("once a code and state connected, the same pair is answered with the one mailbox only to the User who began it in its Sub-account: Kim with it, and the same User in another Sub-account, are refused, the relay is asked only to spend the used code, which it refuses and which changes nothing, and nothing new is connected", async () => {
    await none(STAFF);
    await none(KIM);
    const before = directions().length;
    const mailbox = address(STAFF);
    const back = await signedInAt((await linkFor(STAFF)).url, mailbox);
    const pair = { code: back.code, state: back.state };
    const made = ok<Mailbox>(await connectWith(STAFF, pair), "Harbor's Admin connecting their Gmail in Acme");
    const handle = handleOf((await row(made.id)).ref) ?? '';
    try {
      const at = mark();
      for (const [what, who, subAccount] of [['Kim', KIM, 'Acme'], ['the same User in Birch', STAFF, 'Birch']] as const) {
        const outcome = await connectWith(who, pair, subAccount);
        expect(codeOf(outcome), `${what}: ${said(outcome)}`).toBe('invalid_input');
        expect(said(outcome), what).toContain(STATE_REFUSED);
      }
      expect(relayed(at)).toEqual(['relay.sign-in.finish:200', 'relay.sign-in.finish:200']);
      expect(ok<Mailbox>(await connectWith(STAFF, pair), 'the same pair again in Acme').id).toBe(made.id);
      const birch = ok<{ mailboxes: Mailbox[] }>(await rest(h, STAFF, 'Birch').call('mailboxes.list', {}), "listing Birch's mailboxes").mailboxes.filter((m) => m.address === mailbox);
      expect([birch.length, (await mine(KIM)).length, (await mine(STAFF)).map((m) => m.id), directions().length, await ended(handle)]).toEqual([0, 0, [made.id], before + 1, false]);
    } finally {
      await none(STAFF);
    }
  }, 300_000);

  it("once a code and state connected, the same pair from the same User is refused once the state's hour is up, the relay is asked only to spend the used code, which changes nothing, and the mailbox is left as it was", async () => {
    await none(SAM);
    const mailbox = address(SAM);
    const back = await signedInAt((await linkFor(SAM)).url, mailbox);
    const pair = { code: back.code, state: back.state };
    const made = ok<Mailbox>(await connectWith(SAM, pair), 'Sam connecting his Gmail');
    const kept = await row(made.id);
    const count = directions().length;
    await h.clock.advance(61 * 60_000);
    const at = mark();
    const late = await connectWith(SAM, pair);
    expect(codeOf(late), said(late)).toBe('invalid_input');
    expect(said(late)).toContain(STATE_REFUSED);
    expect(relayed(at)).toEqual(['relay.sign-in.finish:200']);
    expect([(await mine(SAM)).map((m) => m.id), await row(made.id), directions().length]).toEqual([[made.id], kept, count]);
  }, 300_000);

  it("regression: a Gmail code and state offered by another User, or by the same User in another Sub-account, are refused and the code spent: its connection ends at the relay, and the User who began the sign-in connects nothing with it after", async () => {
    await none(STAFF);
    await none(KIM);
    const before = directions().length;
    const back = await signedInAt((await linkFor(STAFF)).url, address(STAFF));
    const handle = directions().at(-1)?.handle ?? '';
    const pair = { code: back.code, state: back.state };
    try {
      const kim = await connectWith(KIM, pair);
      expect(codeOf(kim), said(kim)).toBe('invalid_input');
      expect(await ended(handle)).toBe(true);
      const birch = await connectWith(STAFF, pair, 'Birch');
      expect(codeOf(birch), said(birch)).toBe('invalid_input');
      const own = await connectWith(STAFF, pair);
      expect(codeOf(own), said(own)).not.toBe('ok');
      expect([(await mine(STAFF)).length, (await mine(KIM)).length, directions().length]).toEqual([0, 0, before + 1]);
    } finally {
      await none(STAFF);
    }
  }, 300_000);
});

describe('the direction, and who gives it', () => {
  it("a person who does not agree on the relay's page is sent back with no code and nothing is kept; one who does connects, and the connect's own entry records the direction: who connected it, the wording's version, and when; an assistant cannot connect a mailbox for them", async () => {
    await none(SAM);
    const before = directions().length;
    const mailbox = address(SAM);
    h.fakes.relay.refuseDirection();
    let denied: Awaited<ReturnType<typeof signedInAt>>;
    try {
      denied = await signedInAt((await linkFor(SAM)).url, mailbox);
    } finally {
      h.fakes.relay.refuseDirection(false);
    }
    expect([denied.to, denied.code, denied.error]).toEqual([CALLBACK, null, 'access_denied']);
    expect([directions().length, (await mine(SAM)).length]).toEqual([before, 0]);
    const link = await linkFor(SAM);
    const back = await signedInAt(link.url, mailbox);
    const at = mark();
    const assistant = await h.assistant(SAM, { subAccount: 'Acme' }).driver('mcp').call('mailboxes.connect', { provider: 'gmail', credentials: { code: back.code, state: back.state } });
    expect(codeOf(assistant), said(assistant)).toBe('forbidden');
    expect([relayed(at), (await mine(SAM)).length]).toEqual([[], 0]);
    const made = ok<Mailbox>(await connectWith(SAM, { code: back.code, state: back.state }), 'Sam connecting his Gmail');
    const direction = directions().at(-1);
    expect(Date.parse(direction?.givenAt ?? '')).toBeLessThanOrEqual(h.clock.now());
    const sam = h.world.user(SAM).id;
    expect(await eventsOf('email.mailbox.direction.recorded', made.id)).toEqual([{ mailboxId: made.id, version: direction?.version, givenAt: direction?.givenAt, by: sam }]);
    const { rows } = await h.pools.admin.query<{ action: string; principal_kind: string; principal_id: string }>(
      `SELECT l.action, l.principal_kind, l.principal_id FROM outbox_events e JOIN activity_log l ON l.account_id = e.account_id AND l.id = e.activity_id
        WHERE e.kind = 'business' AND e.event_type = 'email.mailbox.direction.recorded' AND e.data::text LIKE '%' || $1 || '%'`,
      [made.id],
    );
    expect(rows).toEqual([{ action: 'mailboxes.connect', principal_kind: 'user', principal_id: sam }]);
  }, 300_000);
});

describe('the relay misbehaving at a send', () => {
  it("an email the relay refuses for a cause that passes (402 balance, 403 limit, 403 suspended, 429) is not lost and not failed: it waits, and goes once, when the relay takes it", async () => {
    const box = await fresh(SAM);
    const causes: [string, 402 | 403 | 429, string | undefined][] = [
      ['402 balance', 402, 'balance'],
      ['403 limit', 403, 'limit'],
      ['403 suspended', 403, 'suspended'],
      ['429', 429, undefined],
    ];
    for (const [what, status, cause] of causes) {
      const at = mark();
      h.fakes.relay.refuseNext(status, BALANCE, 1, cause);
      let email: Awaited<ReturnType<typeof writes>>;
      try {
        email = await writes(SAM);
        await eventually(() => sends(at).length > 0, `${what}: the send tried`, 2);
      } finally {
        await settle();
      }
      expect(sends(at)[0], what).toBe(`send.mailbox.send:${status}`);
      expect([taken(email.subject).length, (await message(email.id)).status === 'failed'], what).toEqual([0, false]);
      well();
      await eventually(() => taken(email.subject).length > 0, `${what}: the email going once the relay takes it`);
      await h.clock.advance(30 * 60_000);
      await settle();
      expect([taken(email.subject).length, sends(at).filter((c) => c === 'send.mailbox.send:200').length], what).toEqual([1, 1]);
      expect((await message(email.id)).status, what).toMatch(/sent|delivered/);
    }
    expect((await row(box.id)).status).toBe('connected');
  }, 600_000);

  it("an email whose send was not answered, answered by something that is not the relay, or whose answer was lost is found out by its reference and reaches Gmail exactly once", async () => {
    await fresh(SAM);
    const troubles: [string, () => void, string][] = [
      ['the relay does not answer', () => h.fakes.relay.down(), 'send.mailbox.send:none'],
      ['an answer that is not one', () => h.fakes.relay.garbleNext(1), 'send.mailbox.send:502'],
      ["the relay's answer is lost", () => h.fakes.relay.loseNext(1), 'send.mailbox.send:none'],
    ];
    for (const [what, trouble, tried] of troubles) {
      const at = mark();
      trouble();
      let email: Awaited<ReturnType<typeof writes>>;
      try {
        email = await writes(SAM);
        await eventually(() => sends(at).length > 0, `${what}: the send tried`, 2);
      } finally {
        well();
      }
      expect(sends(at)[0], what).toBe(tried);
      await eventually(async () => /sent|delivered/.test((await message(email.id)).status), `${what}: the email going once the relay answers`);
      await h.clock.advance(30 * 60_000);
      await settle();
      expect(taken(email.subject), what).toHaveLength(1);
      expect(sends(at).filter((c) => c === 'send.mailbox.send:200').length, what).toBeLessThanOrEqual(1);
      expect(sends(at).some((c) => c.startsWith('send.mailbox.lookup:')), what).toBe(true);
    }
  }, 600_000);

  it("an email the relay refuses for good (the install's level, a 403 with no code) fails with the relay's reason and is not asked again, and nothing reaches Gmail", async () => {
    await fresh(SAM);
    const stands: [string, string, string | undefined][] = [
      ['the level', LEVEL, 'level'],
      ['a 403 with no code', 'This install may not send from that mailbox.', undefined],
    ];
    for (const [what, reason, cause] of stands) {
      const at = mark();
      h.fakes.relay.refuseNext(403, reason, 1, cause);
      let email: Awaited<ReturnType<typeof writes>>;
      try {
        email = await writes(SAM);
        await eventually(async () => (await message(email.id)).status === 'failed', `${what}: the email failing`);
      } finally {
        well();
      }
      await h.clock.advance(30 * 60_000);
      await settle();
      expect((await message(email.id)).statusDetail, what).toContain(reason);
      expect([sends(at), taken(email.subject).length], what).toEqual([['send.mailbox.send:403'], 0]);
    }
  }, 600_000);

  it('regression: a mailbox whose connection ended at the relay went on showing as connected while every email from it failed: it waits to be signed in to again, its sync state says so, and Needs attention asks its owner to', async () => {
    const box = await fresh(SAM);
    h.fakes.relay.broker.revoke(box.handle);
    const email = await writes(SAM);
    await eventually(async () => (await message(email.id)).status === 'failed', 'the email failing');
    const state = ok<{ state: string }>(await rest(h, SAM).call('mailboxes.sync-status', { id: box.id }), 'reading the sync state').state;
    await settle();
    const items = ok<{ items: Item[] }>(await rest(h, SAM).call('needs-attention.list', {}), 'Sam reading Needs attention').items;
    const raised = items.filter((item) => item.kind === 'mailbox-reconnect' && item.title.startsWith(box.address)).length;
    expect({ status: (await row(box.id)).status, state, raised }).toEqual({ status: 'needs-reconnect', state: 'needs-reconnect', raised: 1 });
  }, 300_000);
});

describe('the end of a mailbox signed in through the relay', () => {
  const asks = (at: number) => relayed(at).filter((c) => c.startsWith('relay.sign-in.disconnect:'));
  const kept = async (known: Set<string>) => (await attention()).filter((item) => !known.has(item.id) && item.kind === 'relay-sign-in-kept');
  const disconnect = async (who: string, id: string) => {
    const gone = ok<Mailbox>(await rest(h, who).call('mailboxes.disconnect', { id }), 'disconnecting the mailbox');
    await settle();
    return gone;
  };

  it("signing in again to a mailbox connected through the relay keeps the one mailbox, takes the new handle and gives the earlier one up at the relay, and it goes on sending", async () => {
    const first = await fresh(SAM);
    const at = mark();
    const second = await connect(SAM, first.address);
    expect([second.id, second.status, second.handle === first.handle]).toEqual([first.id, 'connected', false]);
    expect(asks(at)).toEqual(['relay.sign-in.disconnect:200']);
    expect([await ended(first.handle), await ended(second.handle), (await mine(SAM)).length]).toEqual([true, false, 1]);
    const email = await writes(SAM);
    await eventually(() => taken(email.subject).length > 0, 'the email going from the mailbox signed in to again');
    expect(taken(email.subject)).toHaveLength(1);
  }, 300_000);

  it("a disconnect tells the relay: the connection ends there, the mailbox is disconnected, and an email no longer goes from it", async () => {
    const box = await fresh(SAM);
    const at = mark();
    const gone = await disconnect(SAM, box.id);
    expect(gone.status).toBe('disconnected');
    expect(asks(at)).toEqual(['relay.sign-in.disconnect:200']);
    expect([await ended(box.handle), (await mine(SAM)).length]).toEqual([true, 0]);
    const sent = h.fakes.relay.gmailSent.length;
    await rest(h, SAM).call('conversations.send', { contactId: ok<{ id: string }>(await rest(h, OWNER).call('contacts.create', { firstName: 'Bo', email: `bo.${stamp()}@example.com` }), 'adding a Contact').id, channel: 'email', subject: 'After', body: 'After' });
    await h.clock.advance(5 * 60_000);
    await settle();
    expect([h.fakes.relay.gmailSent.length, sends(at)]).toEqual([sent, []]);
  }, 300_000);

  it("a relay that refuses for no balance, or does not answer, never holds a mailbox's disconnect up: it is disconnected at once, the relay is asked again after a minute, five and fifteen, one Needs attention item shows from the third ask that fails, and it goes once the relay has ended the connection", async () => {
    const first = await fresh(SAM);
    const known = new Set((await attention()).map((item) => item.id));
    let at = mark();
    h.fakes.relay.refuseNext(402, BALANCE, 1, 'balance');
    expect((await disconnect(SAM, first.id)).status).toBe('disconnected');
    expect([asks(at), await ended(first.handle), (await mine(SAM)).length]).toEqual([['relay.sign-in.disconnect:402'], false, 0]);
    await h.clock.advance(61_000);
    await settle();
    expect(asks(at)).toEqual(['relay.sign-in.disconnect:402', 'relay.sign-in.disconnect:200']);
    expect([await ended(first.handle), (await kept(known)).length]).toEqual([true, 0]);

    const second = await connect(SAM);
    at = mark();
    h.fakes.relay.down();
    try {
      expect((await disconnect(SAM, second.id)).status).toBe('disconnected');
      expect([asks(at), (await mine(SAM)).length]).toEqual([['relay.sign-in.disconnect:none'], 0]);
      await h.clock.advance(61_000);
      await settle();
      expect([asks(at).length, (await kept(known)).length]).toEqual([2, 0]);
      await h.clock.advance(5 * 60_000 + 1_000);
      await settle();
      expect(asks(at).length).toBe(3);
      const raised = await kept(known);
      expect(raised.map((item) => item.title)).toEqual(['The relay still holds a sign-in you disconnected']);
      await h.clock.advance(15 * 60_000 + 1_000);
      await settle();
      expect([asks(at).length, (await kept(known)).map((item) => item.id)]).toEqual([4, raised.map((item) => item.id)]);
    } finally {
      well();
    }
    expect(await ended(second.handle)).toBe(false);
    await h.clock.advance(30 * 60_000 + 1_000);
    await settle();
    expect(asks(at).at(-1)).toBe('relay.sign-in.disconnect:200');
    expect([asks(at).length, await ended(second.handle), (await kept(known)).length]).toEqual([5, true, 0]);
  }, 600_000);

  it('a refusal that stands (a 403 with no code: the relay holds no such connection) is nothing left to tell: the mailbox is disconnected and the relay is not asked again', async () => {
    const box = await fresh(SAM);
    const known = new Set((await attention()).map((item) => item.id));
    const at = mark();
    h.fakes.relay.refuseNext(403, 'This install holds no such connection here.', 1);
    expect((await disconnect(SAM, box.id)).status).toBe('disconnected');
    await h.clock.advance(61_000);
    await h.clock.advance(6 * 60_000);
    await settle();
    expect(asks(at)).toEqual(['relay.sign-in.disconnect:403']);
    expect((await kept(known)).length).toBe(0);
  }, 300_000);

  it('regression: a disconnected mailbox went on keeping its handle: it keeps none once released', async () => {
    const box = await fresh(SAM);
    await disconnect(SAM, box.id);
    expect((await row(box.id)).ref ?? '').not.toContain(box.handle);
  }, 300_000);
});

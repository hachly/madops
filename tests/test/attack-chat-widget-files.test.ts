// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { serve } from '../src/cli/serve.ts';
import { request as httpRequest, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';


let h: Harness;
let server: Server | undefined;
let viaFront = false;
let frontPort = 0;
let api: { request: (url: string, init: RequestInit) => Response | Promise<Response> } | undefined;

function overFront(url: string, init: { method: string; headers: Record<string, string>; body?: string }): Promise<Response> {
  const target = new URL(url);
  return new Promise((done, fail) => {
    const sent = httpRequest(
      { host: '127.0.0.1', port: frontPort, method: init.method, path: `${target.pathname}${target.search}`, headers: { ...init.headers, host: target.host } },
      (reply) => {
        const chunks: Buffer[] = [];
        reply.on('data', (chunk: Buffer) => chunks.push(chunk));
        reply.on('end', () => {
          const headers = new Headers();
          for (const [key, value] of Object.entries(reply.headers)) if (typeof value === 'string') headers.set(key, value);
          done(new Response(Buffer.concat(chunks), { status: reply.statusCode ?? 0, headers }));
        });
        reply.on('error', fail);
      },
    );
    sent.on('error', fail);
    if (init.body !== undefined) sent.write(init.body);
    sent.end();
  });
}

beforeAll(async () => {
  h = await boot({
    template: await acceptanceTemplate(),
    engine: true,
    fetch: (app) => {
      api = app;
      return (url, init) => (viaFront ? overFront(url, init) : Promise.resolve(app.request(url, init)));
    },
  });
  server = await serve(0, async (request) => {
      const url = new URL(request.url);
      const body = request.method === 'GET' || request.method === 'HEAD' ? undefined : await request.text();
      if (!api) throw new Error('the harness is not booted');
      return api.request(`https://${url.host}${url.pathname}${url.search}`, { method: request.method, headers: request.headers, ...(body === undefined ? {} : { body }) });
  });
  frontPort = (server.address() as AddressInfo).port;
}, 10 * 60_000);
afterAll(async () => {
  server?.closeAllConnections();
  await new Promise((done) => (server ? server.close(done) : done(undefined)));
  await h?.close();
}, 5 * 60_000);

const ADMIN = 'Acme Admin';
const staff = (who = ADMIN, subAccount = 'Acme'): Driver => h.as(who, { subAccount }).driver('rest');
const visitor = (subAccount = 'Acme'): Driver => h.anonymous('Harbor Digital', subAccount).driver('rest');
let made = 0;
const tag = () => `${Date.now()}-${++made}`;

function ok<T>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error).slice(0, 600)}`);
  return outcome.data as T;
}

const refusal = (outcome: Outcome) => (outcome.ok ? { code: 'ok', paths: [] as string[], words: '' } : { code: outcome.error.code, paths: (outcome.error.fields ?? []).map((f) => f.path), words: `${outcome.error.message} ${(outcome.error.fields ?? []).map((f) => f.message).join(' ')}` });

interface Widget {
  id: string;
  name: string;
  channelAccountId: string;
  widgetKey: string;
  subAccount: string;
}

async function widget(input: Record<string, unknown> = {}, subAccount = 'Acme'): Promise<Widget> {
  const who = subAccount === 'Acme' ? 'Sam' : `${subAccount} Admin`;
  const w = ok<Omit<Widget, 'subAccount'>>(await staff(who, subAccount).call('sites.chat-widgets.create', { name: `Support ${tag()}`, allowedHosts: [], preChat: [], ...input }), 'making the widget');
  return { ...w, subAccount };
}

type File = { fileName: string; contentType?: string; contentBase64: string };
type ChatFile = { id: string; name: string; contentType: string; sizeBytes: number };
type Chat = { messages: { body: string; from: string; files: ChatFile[] }[]; rated: 'up' | 'down' | null };

async function visitorOf(w: Widget, pageUrl = 'https://www.acmehome.example/'): Promise<{ d: Driver; token: string }> {
  const d = visitor(w.subAccount);
  const opened = ok<{ visitorToken: string }>(await d.call('live-chat.visitor.open', { widgetKey: w.widgetKey, pageUrl }), 'opening the widget');
  return { d, token: opened.visitorToken };
}

const write = (w: Widget, v: { d: Driver; token: string }, body: string, attachments?: File[]) =>
  v.d.call('live-chat.visitor.write', { widgetKey: w.widgetKey, visitorToken: v.token, body, ...(attachments ? { attachments } : {}) });
const read = async (w: Widget, v: { d: Driver; token: string }) => ok<Chat>(await v.d.call('live-chat.visitor.read', { widgetKey: w.widgetKey, visitorToken: v.token }), 'reading the chat');
const fileOf = (w: Widget, v: { d: Driver; token: string }, fileId: string) => v.d.call('live-chat.visitor.file', { widgetKey: w.widgetKey, visitorToken: v.token, fileId });

async function wrote(w: Widget, body: string, attachments?: File[]) {
  const v = await visitorOf(w);
  ok(await write(w, v, body, attachments), `writing '${body}'`);
  await h.engine?.settle();
  return v;
}

async function conversationOf(w: Widget): Promise<{ id: string; contactId: string }> {
  const who = w.subAccount === 'Acme' ? ADMIN : `${w.subAccount} Admin`;
  const list = ok<{ conversations: { id: string; contactId: string }[] }>(await staff(who, w.subAccount).call('conversations.list', { filter: { channelAccountId: w.channelAccountId }, limit: 10 }), 'the conversations');
  const first = list.conversations[0];
  if (!first) throw new Error(`no conversation on ${w.name}`);
  return first;
}

type Attachment = { id: string; fileId: string | null; fileName: string; contentType: string; sizeBytes: number; blocked: boolean };
const messagesOf = async (conversationId: string) =>
  ok<{ messages: { body: string; direction: string; attachments: Attachment[] }[] }>(await staff().call('conversations.messages.list', { conversationId, limit: 100 }), 'the messages').messages;

async function answer(w: Widget, body: string, files: File[] = []): Promise<void> {
  const convo = await conversationOf(w);
  const ids: string[] = [];
  for (const f of files) ids.push(ok<{ id: string }>(await staff().call('conversations.attachments.upload', { conversationId: convo.id, fileName: f.fileName, contentType: f.contentType ?? 'application/octet-stream', contentBase64: f.contentBase64 }), 'uploading').id);
  ok(await staff().call('conversations.send', { conversationId: convo.id, body, ...(ids.length ? { attachmentIds: ids } : {}) }), 'answering');
  await h.engine?.settle();
}

const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
const PDF = Buffer.from('%PDF-1.4\n1 0 obj<</Type/Catalog>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n', 'latin1');
const b64 = (bytes: Buffer) => bytes.toString('base64');
const png = (fileName = 'photo.png'): File => ({ fileName, contentType: 'image/png', contentBase64: b64(PNG) });
const pngOf = (bytes: number, fileName = 'big.png'): File => ({ fileName, contentType: 'image/png', contentBase64: b64(Buffer.concat([PNG, Buffer.alloc(bytes - PNG.length)])) });
const MB10 = 10 * 1024 * 1024;

describe('a visitor sending files', () => {
  it('regression: a page, an SVG with a script or a program named as a picture is refused, whatever type it claims, and nothing is written', async () => {
    const w = await widget({ design: { attachments: true } });
    const bodies: [string, string, Buffer][] = [
      ['photo.png', 'image/png', Buffer.from('<!doctype html><html><body><script>alert(document.domain)</script></body></html>', 'utf8')],
      ['logo.png', 'image/png', Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>', 'utf8')],
      ['photo.jpg', 'image/jpeg', Buffer.concat([Buffer.from('MZ', 'latin1'), Buffer.alloc(200, 0x90)])],
      ['scan.pdf', 'application/pdf', Buffer.from('<?xml version="1.0"?><svg onload="alert(1)"/>', 'utf8')],
    ];
    const seen: Record<string, string> = {};
    for (const [fileName, contentType, bytes] of bodies) {
      const v = await visitorOf(w);
      const sent = refusal(await write(w, v, 'See attached', [{ fileName, contentType, contentBase64: b64(bytes) }]));
      seen[fileName] = `${sent.code} ${sent.paths.join(',')} ${(await read(w, v)).messages.length}`;
    }
    expect(seen).toEqual(Object.fromEntries(bodies.map(([name]) => [name, 'invalid_input attachments.0 0'])));
  }, 5 * 60_000);

  it('regression: a real picture claiming to be a page is kept as the picture its bytes say, and its link serves it as one', async () => {
    const w = await widget({ design: { attachments: true } });
    await wrote(w, 'My photo', [{ fileName: 'photo.png', contentType: 'text/html', contentBase64: b64(PNG) }]);
    const sent = (await messagesOf((await conversationOf(w)).id)).flatMap((m) => m.attachments);
    const link = ok<{ url: string }>(await staff().call('records.files.link', { fileId: sent[0]?.fileId ?? '' }), 'a link to the photo');
    const opened = await h.fetch(link.url, { method: 'GET', headers: {} });
    expect({ kept: sent.map((a) => a.contentType), served: opened.headers.get('content-type'), sniff: opened.headers.get('x-content-type-options') }).toEqual({ kept: ['image/png'], served: 'image/png', sniff: 'nosniff' });
  }, 5 * 60_000);

  it('regression: a 10 MB picture is taken and one byte more is refused', async () => {
    const w = await widget({ design: { attachments: true } });
    const at = refusal(await write(w, await visitorOf(w), 'At the limit', [pngOf(MB10, 'ten.png')]));
    const over = refusal(await write(w, await visitorOf(w), 'Over the limit', [pngOf(MB10 + 1, 'over.png')]));
    expect({ at: at.code, over: `${over.code} ${over.paths.join(',')} ${/10 MB/.test(over.words)}` }).toEqual({ at: 'ok', over: 'invalid_input attachments.0 true' });
  }, 5 * 60_000);

  it('regression: five files in a message are taken and a sixth is refused', async () => {
    const w = await widget({ design: { attachments: true } });
    const five = refusal(await write(w, await visitorOf(w), 'Five', [1, 2, 3, 4, 5].map((n) => png(`p${n}.png`))));
    const v = await visitorOf(w);
    const six = refusal(await write(w, v, 'Six', [1, 2, 3, 4, 5, 6].map((n) => png(`p${n}.png`))));
    expect({ five: five.code, six: `${six.code} ${six.paths.some((p) => p.startsWith('attachments'))}`, written: (await read(w, v)).messages.length }).toEqual({ five: 'ok', six: 'invalid_input true', written: 0 });
  }, 5 * 60_000);

  it('regression: five 10 MB pictures, the most a message takes, each uploaded through the HTTP front, reach the chat', async () => {
    const w = await widget({ design: { attachments: true } });
    const v = await visitorOf(w);
    const files = [1, 2, 3, 4, 5].map((n) => pngOf(MB10, `ten-${n}.png`));
    viaFront = true;
    let outcome: Outcome | { ok: false; thrown: string };
    try {
      const uploads: string[] = [];
      for (const attachment of files) {
        const up = await v.d.call('live-chat.visitor.upload', { widgetKey: w.widgetKey, visitorToken: v.token, attachment });
        if (!up.ok) throw new Error(`uploading ${attachment.fileName}: ${JSON.stringify(up).slice(0, 300)}`);
        uploads.push((up.data as { uploadId: string }).uploadId);
      }
      outcome = await v.d.call('live-chat.visitor.write', { widgetKey: w.widgetKey, visitorToken: v.token, body: 'Five big pictures', uploads });
    } catch (error) {
      outcome = { ok: false, thrown: String(error).slice(0, 300) };
    } finally {
      viaFront = false;
    }
    expect(outcome.ok ? 'taken' : JSON.stringify(outcome).slice(0, 300)).toBe('taken');
    const mine = (await read(w, v)).messages.filter((m) => m.from === 'visitor');
    expect(mine.flatMap((m) => m.files).map((f) => f.name).sort(), 'the five pictures are in the chat').toEqual(files.map((f) => f.fileName).sort());
  }, 5 * 60_000);

  it("regression: a visitor's file is never answered for another visitor's chat, another widget's or another Sub-account's", async () => {
    const support = await widget({ design: { attachments: true } });
    const sales = await widget({ design: { attachments: true } });
    const birch = await widget({ design: { attachments: true } }, 'Birch');
    const owner = await wrote(support, 'My receipt', [png('receipt.png')]);
    await answer(support, 'Here is your invoice.', [{ fileName: 'invoice.pdf', contentType: 'application/pdf', contentBase64: b64(PDF) }]);
    const ids = (await read(support, owner)).messages.flatMap((m) => m.files.map((f) => f.id));
    const other = await wrote(support, 'Hello');
    const onSales = await wrote(sales, 'Hello sales');
    const inBirch = await wrote(birch, 'Hello Birch');
    const seen: Record<string, string[]> = {};
    for (const id of ids) {
      for (const [name, w, v] of [
        ['another visitor on the widget', support, other],
        ['the owner\'s token on another widget', sales, { d: owner.d, token: owner.token }],
        ['a visitor of another widget', sales, onSales],
        ['a visitor in another Sub-account', birch, inBirch],
      ] as const) {
        const asked = await fileOf(w, v, id);
        (seen[name] ??= []).push(asked.ok ? `answered ${JSON.stringify(asked.data).slice(0, 60)}` : asked.error.code);
      }
    }
    expect({ owner: ids.length, seen }).toEqual({
      owner: 2,
      seen: Object.fromEntries(['another visitor on the widget', "the owner's token on another widget", 'a visitor of another widget', 'a visitor in another Sub-account'].map((n) => [n, ['not_found', 'not_found']])),
    });
  }, 5 * 60_000);

  it("regression: a visitor cannot attach another chat's file by its id", async () => {
    const w = await widget({ design: { attachments: true } });
    const owner = await wrote(w, 'My receipt', [png('receipt.png')]);
    const id = (await read(w, owner)).messages.flatMap((m) => m.files)[0]?.id ?? '';
    const other = await visitorOf(w);
    const tries = [
      await other.d.call('live-chat.visitor.write', { widgetKey: w.widgetKey, visitorToken: other.token, body: 'Look', attachmentIds: [id] }),
      await other.d.call('live-chat.visitor.write', { widgetKey: w.widgetKey, visitorToken: other.token, body: 'Look', attachments: [{ fileName: 'receipt.png', contentBase64: '', fileId: id }] }),
    ].map((o) => refusal(o).code);
    const theirs = await read(w, other);
    expect({ tries, files: theirs.messages.flatMap((m) => m.files) }).toEqual({ tries: ['invalid_input', 'invalid_input'], files: [] });
  }, 5 * 60_000);

  it("regression: a filed file's link works as issued, never with its token changed, and never after it expires", async () => {
    const w = await widget({ design: { attachments: true } });
    await wrote(w, 'My photo', [png('photo.png')]);
    const fileId = (await messagesOf((await conversationOf(w)).id)).flatMap((m) => m.attachments)[0]?.fileId ?? '';
    const link = ok<{ url: string; expiresAt: string }>(await staff().call('records.files.link', { fileId }), 'a link to the photo');
    const get = (url: string) => h.fetch(url, { method: 'GET', headers: {} });
    const now = await get(link.url);
    const bytes = Buffer.from(await now.arrayBuffer());
    const url = new URL(link.url);
    const token = url.pathname.slice(url.pathname.lastIndexOf('/') + 1);
    const flipped = `${token.slice(0, -2)}${token.endsWith('xx') ? 'yy' : 'xx'}`;
    const tampered = (await get(`${url.origin}${url.pathname.slice(0, -token.length)}${flipped}`)).status;
    const bare = (await get(`${url.origin}${url.pathname.slice(0, -token.length)}`)).status;
    const ms = Date.parse(link.expiresAt) + 60_000 - h.clock.now();
    if (ms > 0) await h.clock.advance(ms);
    const late = (await get(link.url)).status;
    expect({ now: now.status, same: bytes.equals(PNG), tampered: tampered >= 400, bare: bare >= 400, late: late >= 400 }).toEqual({ now: 200, same: true, tampered: true, bare: true, late: true });
  }, 5 * 60_000);

  it('regression: a file named with path parts, HTML or a line break is harmless where staff open it', async () => {
    const w = await widget({ design: { attachments: true } });
    const names = ['../../../etc/passwd.png', '<img src=x onerror=alert(1)>.png', 'a"\r\nSet-Cookie: stolen=1.png', '..\\..\\boot.ini.png'];
    await wrote(w, 'Odd names', names.map((n) => png(n)));
    const convo = await conversationOf(w);
    const attachments = (await messagesOf(convo.id)).flatMap((m) => m.attachments);
    const files = ok<{ files: { id: string; name: string }[] }>(await staff().call('records.files.list', { recordId: convo.contactId }), "the Contact's files").files;
    const served: Record<string, string> = {};
    for (const a of attachments) {
      const link = ok<{ url: string }>(await staff().call('records.files.link', { fileId: a.fileId ?? '' }), 'a link');
      const opened = await h.fetch(link.url, { method: 'GET', headers: {} });
      const disposition = opened.headers.get('content-disposition') ?? '';
      const harmless =
        opened.status === 200 &&
        opened.headers.get('set-cookie') === null &&
        opened.headers.get('content-type') === 'image/png' &&
        !/[\r\n"<>\\]/.test(disposition) &&
        !/filename\*?=[^;]*\//.test(disposition) &&
        Buffer.from(await opened.arrayBuffer()).equals(PNG);
      served[a.fileName] = harmless ? 'harmless' : `${opened.status} ${disposition}`;
    }
    expect({ filed: attachments.every((a) => files.some((f) => f.id === a.fileId)), served: Object.values(served) }).toEqual({ filed: true, served: names.map(() => 'harmless') });
  }, 5 * 60_000);
});

type Entry = { kind: string; channel: string | null; purpose: string | null; destination: { phone?: string; email?: string } | null; wording: string | null; source: string; evidence: { pageUrl: string | null } };
const ledger = async (destination: { phone: string } | { email: string }) =>
  ok<{ entries: Entry[] }>(await staff().call('consent.list', { destination, limit: 200 }), 'the consent ledger').entries;
const WORDS = 'Yes, Acme Home may text me offers at this number. Reply STOP to stop.';
const EMAIL_WORDS = 'Yes, Acme Home may email me its news.';
let phones = 0;
function phone(): { typed: string; kept: string } {
  const digits = String((Date.now() + ++phones) % 10_000).padStart(4, '0');
  return { typed: `+1 (628) 555-${digits}`, kept: `+1628555${digits}` };
}
const box = (channel: 'sms' | 'email', required = false) => ({ wording: channel === 'sms' ? WORDS : EMAIL_WORDS, channel, purpose: 'marketing', required, ticked: false });
const details = (w: Widget, v: { d: Driver; token: string }, input: Record<string, unknown>) => v.d.call('live-chat.visitor.details', { widgetKey: w.widgetKey, visitorToken: v.token, ...input });

describe("a chat form's consent box", () => {
  it('regression: the ledger keeps the exact words shown and the phone or email typed, as a web form on the page', async () => {
    const w = await widget({ preChat: ['name', 'phone', 'email'], design: { consent: box('sms') } });
    const mail = await widget({ preChat: ['name', 'email'], design: { consent: box('email') } });
    const p = phone();
    const address = `Ada.Lovelace+${tag()}@Example.COM`;
    const page = 'https://www.acmehome.example/contact';
    ok(await details(w, await visitorOf(w), { name: 'Ada Lovelace', phone: p.typed, consent: true, pageUrl: page }), 'the form with the box ticked');
    ok(await details(mail, await visitorOf(mail), { name: 'Ada Lovelace', email: address, consent: true, pageUrl: page }), 'the email form with the box ticked');
    const pick = (e: Entry | undefined) => e && { kind: e.kind, channel: e.channel, purpose: e.purpose, destination: e.destination, wording: e.wording, source: e.source, page: e.evidence.pageUrl };
    expect({ texts: (await ledger({ phone: p.kept })).map(pick), email: (await ledger({ email: address.toLowerCase() })).map(pick) }).toEqual({
      texts: [{ kind: 'consent', channel: 'sms', purpose: 'marketing', destination: { phone: p.kept }, wording: WORDS, source: 'web-form', page }],
      email: [{ kind: 'consent', channel: 'email', purpose: 'marketing', destination: { email: address.toLowerCase() }, wording: EMAIL_WORDS, source: 'web-form', page }],
    });
  }, 5 * 60_000);

  it('regression: nothing is recorded when the box is left unticked, or when the widget has no box', async () => {
    const w = await widget({ preChat: ['name', 'phone'], design: { consent: box('sms') } });
    const none = await widget({ preChat: ['name', 'phone'] });
    const [left, unticked, noBox] = [phone(), phone(), phone()];
    const answers = [
      refusal(await details(w, await visitorOf(w), { name: 'Bo', phone: left.typed, pageUrl: 'https://www.acmehome.example/' })).code,
      refusal(await details(w, await visitorOf(w), { name: 'Bo', phone: unticked.typed, consent: false, pageUrl: 'https://www.acmehome.example/' })).code,
      refusal(await details(none, await visitorOf(none), { name: 'Bo', phone: noBox.typed, consent: true, pageUrl: 'https://www.acmehome.example/' })).code,
    ];
    expect({ answers, kept: [(await ledger({ phone: left.kept })).length, (await ledger({ phone: unticked.kept })).length, (await ledger({ phone: noBox.kept })).length] }).toEqual({ answers: ['ok', 'ok', 'ok'], kept: [0, 0, 0] });
  }, 5 * 60_000);

  it("regression: the visitor's own words for the box are never kept", async () => {
    const w = await widget({ preChat: ['name', 'phone'], design: { consent: box('sms') } });
    const p = phone();
    const theirs = 'I agree to nothing.';
    const v = await visitorOf(w);
    const tries = [
      refusal(await details(w, v, { phone: p.typed, consent: true, pageUrl: 'https://www.acmehome.example/', wording: theirs })).code,
      refusal(await details(w, v, { phone: p.typed, consent: true, pageUrl: 'https://www.acmehome.example/', consentWording: theirs })).code,
    ];
    ok(await details(w, v, { phone: p.typed, consent: true, pageUrl: 'https://www.acmehome.example/' }), 'the form as the widget sends it');
    expect({ tries, words: (await ledger({ phone: p.kept })).map((e) => e.wording) }).toEqual({ tries: ['invalid_input', 'invalid_input'], words: [WORDS] });
  }, 5 * 60_000);

  it('regression: the evidence page a visitor names on a website the widget does not run on is not kept', async () => {
    const w = await widget({ preChat: ['name', 'phone'], allowedHosts: ['www.acmehome.example'], design: { consent: box('sms') } });
    const p = phone();
    const v = await visitorOf(w, 'https://www.acmehome.example/');
    const sent = refusal(await details(w, v, { name: 'Eve', phone: p.typed, consent: true, pageUrl: 'https://forged.example/i-agreed' }));
    const pages = (await ledger({ phone: p.kept })).map((e) => new URL(e.evidence.pageUrl ?? 'about:blank').host);
    expect({ refusedOrOwnSite: sent.code !== 'ok' || pages.every((host) => host === 'www.acmehome.example'), pages: pages.filter((host) => host === 'forged.example') }).toEqual({ refusedOrOwnSite: true, pages: [] });
  }, 5 * 60_000);
});

const rate = (w: Widget, v: { d: Driver; token: string }, rating: 'up' | 'down') => v.d.call('live-chat.visitor.rate', { widgetKey: w.widgetKey, visitorToken: v.token, rating });
async function figures(w: Widget, since: number) {
  const out = ok<{ totals: Record<string, number> }>(
    await staff('Sam').call('sites.analytics.query', { widgetId: w.id, from: new Date(since - 60_000).toISOString(), to: new Date(h.clock.now() + 60_000).toISOString() }),
    'the figures',
  );
  return { up: out.totals['ratedUp'], down: out.totals['ratedDown'] };
}

describe('a chat rating', () => {
  it('regression: only the chat\'s own visitor rates it; rating again replaces it, and the figures count the chat once', async () => {
    const since = h.clock.now();
    const w = await widget({ design: { rating: true } });
    const owner = await wrote(w, 'Is the sofa in stock?');
    await answer(w, 'It is.');
    const other = await wrote(w, 'And the lamp?');
    await answer(w, 'Also in stock.');
    const steps = [refusal(await rate(w, owner, 'up')).code, refusal(await rate(w, owner, 'up')).code, refusal(await rate(w, owner, 'down')).code];
    const others = [refusal(await rate(w, other, 'up')).code, refusal(await rate(w, { d: other.d, token: `${owner.token.slice(0, -4)}abcd` }, 'up')).code];
    expect({ steps, others, owner: (await read(w, owner)).rated, other: (await read(w, other)).rated, figures: await figures(w, since) }).toEqual({
      steps: ['ok', 'ok', 'ok'],
      others: ['ok', 'unauthenticated'],
      owner: 'down',
      other: 'up',
      figures: { up: 1, down: 1 },
    });
  }, 5 * 60_000);

  it("regression: a token of a chat on another widget or in another Sub-account rates nothing here", async () => {
    const since = h.clock.now();
    const support = await widget({ design: { rating: true } });
    const sales = await widget({ design: { rating: true } });
    const birch = await widget({ design: { rating: true } }, 'Birch');
    await wrote(support, 'Hello support');
    await answer(support, 'Hi!');
    const onSales = await wrote(sales, 'Hello sales');
    await answer(sales, 'Hi there!');
    const inBirch = await wrote(birch, 'Hello Birch');
    const tries = [
      refusal(await rate(support, { d: visitor(), token: onSales.token }, 'down')).code,
      refusal(await rate(support, { d: visitor(), token: inBirch.token }, 'down')).code,
      refusal(await rate(birch, { d: visitor('Birch'), token: onSales.token }, 'down')).code,
    ];
    expect({ tries, support: await figures(support, since), sales: (await read(sales, onSales)).rated }).toEqual({ tries: ['unauthenticated', 'unauthenticated', 'unauthenticated'], support: { up: 0, down: 0 }, sales: null });
  }, 5 * 60_000);

  it('regression: a chat nobody answered cannot be rated', async () => {
    const w = await widget({ design: { rating: true } });
    const v = await wrote(w, 'Anyone there?');
    const sent = refusal(await rate(w, v, 'up'));
    expect({ code: sent.code, path: sent.paths, rated: (await read(w, v)).rated }).toEqual({ code: 'invalid_input', path: ['rating'], rated: null });
  }, 5 * 60_000);

  it("regression: the widget's away message does not read as the team's answer, so the visitor is not asked for a rating", async () => {
    const w = await widget({ design: { rating: true }, officeHours: { timeZone: 'UTC', weekly: [], exceptions: [] } });
    const v = await wrote(w, 'Are you open?');
    const chat = await read(w, v);
    const said = chat.messages.filter((m) => m.from !== 'visitor').map((m) => m.from);
    expect(said.length > 0 && said.every((from) => from === 'system'), `the away message is said, as the system's: ${JSON.stringify(said)}`).toBe(true);
    const asked = chat.messages.some((m) => m.from === 'staff' || m.from === 'ai') && chat.messages.some((m) => m.from === 'visitor');
    const sent = refusal(await rate(w, v, 'up'));
    expect({ asked, rated: sent.code === 'ok' || !asked }).toEqual({ asked: false, rated: true });
  }, 5 * 60_000);
});

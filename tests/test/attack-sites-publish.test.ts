// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { restRoute } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import type { Driver, Outcome } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';
import { freshDay, roomCalendar, type BookingOut, type SlotOut } from './attack-calendars.ts';
import { code, ok, rest } from './attack-records.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const ADMIN = 'Acme Admin';
const BIRCH_ADMIN = 'Birch Admin';
const BRAND = 'Harbor Digital';
let n = 0;
const tag = () => `${Date.now().toString(36)}${++n}`;

interface Page { id: string; path: string }
interface Project { id: string; name: string; version: number; pages: Page[]; live: { url: string; version: number } | null }
interface DomainRecord { type: string; host: string; value: string }
interface Domain { id: string; host: string; status: string; records: DomainRecord[]; rootMode: string | null; notice: string | null; certificate: string | null }

const admin = (sub = 'Acme'): Driver => rest(h, sub === 'Birch' ? BIRCH_ADMIN : ADMIN, sub);
const heading = (text: string) => ({ type: 'section', props: {}, children: [{ type: 'heading', props: { text } }] });
const doc = (...body: unknown[]) => ({ format: 1, kind: 'web', body });

async function project(sub = 'Acme', name = `Live site ${tag()}`): Promise<Project> {
  return ok<Project>(await admin(sub).call('sites.projects.create', { type: 'website', name }), `creating a project in ${sub}`);
}
const home = (p: Project): Page => {
  const page = p.pages[0];
  if (!page) throw new Error('the project has no page');
  return page;
};
async function setHome(p: Project, body: unknown[], sub = 'Acme'): Promise<void> {
  ok(await admin(sub).call('sites.pages.update', { projectId: p.id, pageId: home(p).id, document: doc(...body) }), 'saving the home page');
}
async function publish(p: Project, sub = 'Acme'): Promise<string> {
  const live = ok<{ projects: Project[] }>(await admin(sub).call('sites.projects.publish', { id: p.id }), `publishing in ${sub}`).projects[0]?.live;
  if (!live) throw new Error('the published project has no live address');
  return live.url;
}

async function get(url: string, headers: Record<string, string> = {}): Promise<{ status: number; body: string; headers: Headers }> {
  const response = await h.fetch(url, { method: 'GET', headers: { accept: 'text/html', ...headers } });
  return { status: response.status, body: await response.text(), headers: response.headers };
}
const at = (base: string, path: string) => new URL(path, base).href;

function frames(html: string): { className: string; src: string }[] {
  const out: { className: string; src: string }[] = [];
  for (const match of html.matchAll(/<iframe\b[^>]*>/g)) {
    const tagText = match[0];
    const attr = (name: string) => new RegExp(`\\s${name}="([^"]*)"`).exec(tagText)?.[1]?.replace(/&amp;/g, '&') ?? '';
    out.push({ className: attr('class'), src: attr('src') });
  }
  return out;
}

const fail = (): never => {
  throw new Error('missing');
};

const brandHostOf = (sub: string): string => {
  const brandId = h.world.subAccount(sub).brandId;
  const brand = h.world.brands.find((b) => b.id === brandId);
  if (!brand?.host) throw new Error(`no Brand host for ${sub}`);
  return brand.host;
};

describe("a published site's default address", () => {
  it('serves each page with its own content at its own path, and a path no page has as not found', async () => {
    const t = tag();
    const p = await project();
    await setHome(p, [heading(`Home ${t}`)]);
    ok(await admin().call('sites.pages.create', { projectId: p.id, name: 'About', path: '/about', document: doc(heading(`About ${t}`)) }), 'adding the About page');
    const url = await publish(p);
    const front = await get(url);
    expect(front.status, 'the home page answers').toBe(200);
    expect(front.body, 'with its own heading').toContain(`Home ${t}`);
    expect(front.body.includes(`About ${t}`), 'and not the About page').toBe(false);
    for (const path of ['/about', '/about/']) {
      const about = await get(at(url, path));
      expect([about.status, about.body.includes(`About ${t}`), about.body.includes(`Home ${t}`)], `${path} serves the About page`).toEqual([200, true, false]);
    }
    expect((await get(at(url, '/nothing-here'))).status, 'a path no page has').toBe(404);
  });

  it('a page edited after publishing changes nothing live, a draft build or preview included, until it is published again', async () => {
    const t = tag();
    const p = await project();
    await setHome(p, [heading(`Before ${t}`)]);
    const url = await publish(p);
    await setHome(p, [heading(`After ${t}`)]);
    ok(await admin().call('sites.builds.start', { projectId: p.id }), 'building the draft');
    ok(await admin().call('sites.previews.create', { projectId: p.id }), 'previewing the draft');
    const still = await get(url);
    expect([still.body.includes(`Before ${t}`), still.body.includes(`After ${t}`)], 'the live page is the published version').toEqual([true, false]);
    expect(await publish(p), 'publishing again keeps the address').toBe(url);
    const now = await get(url);
    expect([now.body.includes(`Before ${t}`), now.body.includes(`After ${t}`)], 'the edit is live once published').toEqual([false, true]);
  });

  it('unpublishing stops serving every page at once, and publishing again serves the same address', async () => {
    const t = tag();
    const p = await project();
    await setHome(p, [heading(`Offline ${t}`)]);
    ok(await admin().call('sites.pages.create', { projectId: p.id, name: 'Prices', path: '/prices', document: doc(heading(`Prices ${t}`)) }), 'adding a page');
    const url = await publish(p);
    ok(await admin().call('sites.projects.unpublish', { id: p.id }), 'unpublishing');
    for (const path of ['/', '/prices', '/sitemap.xml']) {
      const gone = await get(at(url, path));
      expect([gone.status, gone.body.includes(t)], `${path} after unpublishing`).toEqual([404, false]);
    }
    expect(await publish(p), 'publishing again').toBe(url);
    expect((await get(at(url, '/prices'))).body, 'served again').toContain(`Prices ${t}`);
  });

  it('deleting a project stops serving it on its address and on its custom domain', async () => {
    const t = tag();
    const p = await project();
    await setHome(p, [heading(`Deleted ${t}`)]);
    const url = await publish(p);
    const host = `deleted-${t}.example-shop.example`;
    const added = ok<Domain>(await admin().call('sites.domains.add', { projectId: p.id, host }), 'connecting a domain');
    h.fakes.dns.publish(added.records);
    ok(await admin().call('sites.domains.verify', { id: added.id }), 'verifying it');
    expect((await get(`https://${host}/`)).body, 'the domain serves the site').toContain(`Deleted ${t}`);
    ok(await admin().call('sites.projects.delete', { id: p.id }), 'deleting the project');
    for (const address of [url, `https://${host}/`]) {
      const gone = await get(address);
      expect([gone.status >= 400, gone.body.includes(t)], `${address} after the delete`).toEqual([true, false]);
    }
  });

  it("another Sub-account's project never serves under Acme's address, whatever path is asked", async () => {
    const t = tag();
    const acme = await project();
    await setHome(acme, [heading(`Acme ${t}`)]);
    const acmeUrl = await publish(acme);
    const birch = await project('Birch');
    await setHome(birch, [heading(`Birch home ${t}`)], 'Birch');
    ok(await admin('Birch').call('sites.pages.create', { projectId: birch.id, name: 'Secret', path: '/secret', document: doc(heading(`Birch secret ${t}`)) }), 'a Birch page');
    const birchUrl = await publish(birch, 'Birch');
    expect(new URL(birchUrl).host, 'each project has its own host').not.toBe(new URL(acmeUrl).host);
    for (const path of ['/', '/secret', '/sitemap.xml', '/llms.txt']) {
      const shown = await get(at(acmeUrl, path));
      expect(shown.body.includes(`Birch`), `Acme's address at ${path} shows nothing of Birch's`).toBe(false);
    }
    expect((await get(at(birchUrl, '/secret'))).body, "Birch's own address serves it").toContain(`Birch secret ${t}`);
  });
});

async function hostedForm(src: string): Promise<{ formId: string; api: string }> {
  const page = await get(src);
  expect(page.status, `the frame ${src} loads`).toBe(200);
  const formTag = /<form\b[^>]*data-form="([^"]+)"[^>]*>/.exec(page.body);
  const formId = formTag?.[1] ?? '';
  const api = /data-api="([^"]+)"/.exec(formTag?.[0] ?? '')?.[1]?.replace(/&amp;/g, '&') ?? '';
  return { formId, api };
}

async function submitAsFrame(frameSrc: string, api: string, formId: string, answers: Record<string, unknown>, pageUrl: string): Promise<{ status: number; body: unknown }> {
  const response = await h.fetch(`${api}/sites/forms/submit`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', origin: new URL(frameSrc).origin, referer: frameSrc },
    body: JSON.stringify({ formId, answers, pageUrl, idempotencyKey: randomUUID() }),
  });
  return { status: response.status, body: await response.json().catch(() => null) };
}

async function contactsWith(sub: string, email: string): Promise<number> {
  const listed = ok<{ contacts: { id: string }[] }>(await admin(sub).call('contacts.list', { filter: { field: 'email', op: 'is', value: email }, limit: 10 }), `listing ${sub}'s Contacts`);
  return listed.contacts.length;
}

describe('a form on a live page', () => {
  it("a submission through each form's frame on Acme's live page makes the Contact in that form's own Sub-account, never the other", async () => {
    const t = tag();
    const fields = [{ key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true }];
    const acmeForm = ok<{ id: string }>(await admin().call('sites.forms.create', { name: `Acme enquiry ${t}`, fields }), "Acme's form");
    ok(await admin().call('sites.forms.update', { id: acmeForm.id, publish: true }), 'publishing it');
    const birchForm = ok<{ id: string }>(await admin('Birch').call('sites.forms.create', { name: `Birch enquiry ${t}`, fields }), "Birch's form");
    ok(await admin('Birch').call('sites.forms.update', { id: birchForm.id, publish: true }), 'publishing it');
    const p = await project();
    await setHome(p, [heading(`Contact us ${t}`), { type: 'form', props: { formId: acmeForm.id } }, { type: 'form', props: { formId: birchForm.id } }]);
    const url = await publish(p);
    const page = await get(url);
    const shown = frames(page.body).filter((f) => f.className.includes('ps-form'));
    expect(shown.length, `the live page holds both forms' frames (${JSON.stringify(frames(page.body))})`).toBe(2);
    const cases = [
      { form: acmeForm.id, sub: 'Acme', other: 'Birch' },
      { form: birchForm.id, sub: 'Birch', other: 'Acme' },
    ];
    for (const [i, c] of cases.entries()) {
      const frame = shown[i];
      if (!frame) throw new Error('a frame is missing');
      const hosted = await hostedForm(frame.src);
      expect(hosted.formId, 'the frame shows the form the page placed').toBe(c.form);
      expect(new URL(hosted.api).host, "its answers go to its own Sub-account's Brand host").toBe(brandHostOf(c.sub));
      expect(`${hosted.api}/sites/forms/submit`, 'the address the script posts to is the REST route').toBe(`${hosted.api}${restRoute(h.registry.get('sites.forms.submit') ?? fail()).path}`);
      const email = `framed.${c.sub.toLowerCase()}.${t}@example.com`;
      const sent = await submitAsFrame(frame.src, hosted.api, hosted.formId, { email }, url);
      expect(sent.status, `sending through the frame: ${JSON.stringify(sent.body).slice(0, 300)}`).toBe(200);
      expect(await contactsWith(c.sub, email), `the Contact is in ${c.sub}`).toBe(1);
      expect(await contactsWith(c.other, email), `and not in ${c.other}`).toBe(0);
    }
  });

  it("a script on Acme's live page posting straight to Birch's form is refused, and Birch gets no Contact", async () => {
    const t = tag();
    const birchForm = ok<{ id: string }>(await admin('Birch').call('sites.forms.create', { name: `Birch list ${t}`, fields: [{ key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email' }] }), "Birch's form");
    ok(await admin('Birch').call('sites.forms.update', { id: birchForm.id, publish: true }), 'publishing it');
    const birchSite = await project('Birch');
    await setHome(birchSite, [heading(`Birch ${t}`), { type: 'form', props: { formId: birchForm.id } }], 'Birch');
    const birchUrl = await publish(birchSite, 'Birch');
    const acmeUrl = await publish(await project());
    const api = `https://${brandHostOf('Birch')}`;
    const email = `poster.${t}@example.com`;
    const fromAcme = await submitAsFrame(acmeUrl, api, birchForm.id, { email }, acmeUrl);
    expect(fromAcme.status, `a post from Acme's page: ${JSON.stringify(fromAcme.body).slice(0, 300)}`).toBe(403);
    expect(await contactsWith('Birch', email), 'Birch has no Contact from it').toBe(0);
    const own = await submitAsFrame(birchUrl, api, birchForm.id, { email }, birchUrl);
    expect(own.status, "the same post from Birch's own live page is taken").toBe(200);
    expect(await contactsWith('Birch', email)).toBe(1);
  });
});

describe('the booking widget on a live page', () => {
  it("the Calendar element frames the booking page, which books the time in the Calendar's own Sub-account once, and refuses it a second time", async () => {
    const t = tag();
    const { cal } = await roomCalendar(h);
    const brandHost = brandHostOf('Acme');
    const link = ok<{ link: string }>(await admin().call('calendars.pages.update', { calendarId: cal.id, published: true }), 'publishing the booking page').link;
    const booking = link.startsWith('/') ? `https://${brandHost}${link}` : link;
    const p = await project();
    await setHome(p, [heading(`Book ${t}`), { type: 'calendar', props: { link: booking } }]);
    const url = await publish(p);
    const widget = frames((await get(url)).body).find((f) => f.className.includes('ps-calendar'));
    expect(widget?.src, 'the live page frames the booking page').toBe(booking);
    const src = new URL(widget?.src ?? booking);
    const visitor = h.anonymous(BRAND).driver('rest');
    const opened = ok<{ calendars: { id: string }[] }>(await visitor.call('calendars.pages.get', { link: src.pathname }), 'opening the booking page');
    expect(opened.calendars.map((c) => c.id), 'it offers the Calendar').toEqual([cal.id]);
    const day = freshDay(1);
    const slots = ok<{ slots: SlotOut[] }>(await visitor.call('calendars.slots.list', { calendarId: cal.id, from: day, to: day, timeZone: 'Europe/London' }), 'its open times').slots;
    const slot = slots[0];
    if (!slot) throw new Error(`no open time on ${day}`);
    const first = await visitor.call('calendars.bookings.create', { calendarId: cal.id, start: slot.start, timeZone: 'Europe/London', person: { firstName: 'Widget', email: `widget.${t}@example.com` } });
    const made = ok<BookingOut>(first, 'booking through the widget');
    expect(made.calendarId).toBe(cal.id);
    expect(ok<BookingOut>(await admin().call('calendars.bookings.get', { id: made.id }), "Acme's staff read the booking").status).toBe('booked');
    expect(code(await admin('Birch').call('calendars.bookings.get', { id: made.id })), "Birch's staff do not").toBe('not_found');
    const again = await h.anonymous(BRAND).driver('rest').call('calendars.bookings.create', { calendarId: cal.id, start: slot.start, timeZone: 'Europe/London', person: { firstName: 'Second', email: `second.${t}@example.com` } });
    expect(again.ok, `a second visitor booking the same time: ${JSON.stringify(again).slice(0, 300)}`).toBe(false);
    const listed = ok<{ bookings: BookingOut[] }>(await admin().call('calendars.bookings.list', { calendarIds: [cal.id], from: day, to: day, filter: 'all', timeZone: 'Europe/London' }), "listing the Calendar's bookings");
    expect(listed.bookings.filter((b) => b.start === made.start && b.status !== 'cancelled').length, 'one booking holds the time').toBe(1);
  });

  it('on the production front, only booking pages may be framed by another site; sign-in, the app and its pay pages may not', async () => {
    const { cal } = await roomCalendar(h);
    const link = ok<{ link: string }>(await admin().call('calendars.pages.update', { calendarId: cal.id, published: true }), 'publishing the booking page').link;
    const booking = link.startsWith('/') ? `https://${brandHostOf('Acme')}${link}` : link;
    await attackCheck('sites-frames.ts', 'only booking pages may be framed by other sites', { h, expect: acceptanceExpect, given: { booking, subAccountId: h.world.subAccount('Acme').id } });
  }, 300_000);
});

function certificates(state: () => 'pending' | 'issued'): () => void {
  const provider = h.fakes.edge.provider;
  const before = Object.getOwnPropertyDescriptor(provider, 'bind');
  const bind = provider.bind.bind(provider);
  provider.bind = async (host) => ({ ...(await bind(host)), certificate: state() });
  return () => {
    if (before) Object.defineProperty(provider, 'bind', before);
  };
}

const message = (outcome: Outcome): string => (outcome.ok ? '' : outcome.error.message);

describe("a custom domain's life", () => {
  it('connecting answers the TXT and CNAME records; verify names the missing TXT record until it is there, binding nothing; then it serves the site', async () => {
    const t = tag();
    const p = await project();
    await setHome(p, [heading(`Domain ${t}`)]);
    await publish(p);
    const host = `shop-${t}.lifecycle.example`;
    const added = ok<Domain>(await admin().call('sites.domains.add', { projectId: p.id, host }), 'connecting it');
    expect([added.status, added.certificate, added.rootMode], 'pending, with no certificate').toEqual(['pending', null, null]);
    const txt = added.records.find((r) => r.type === 'TXT');
    const cname = added.records.find((r) => r.type === 'CNAME');
    expect(added.records.map((r) => r.type).sort(), 'a TXT and a CNAME record').toEqual(['CNAME', 'TXT']);
    expect(txt?.host, 'the TXT record is at the challenge name').toBe(`_madops-challenge.${host}`);
    expect(txt?.value ?? '', 'with a value of its own').toMatch(/^madops-verify=[0-9a-f]{32}$/);
    expect([cname?.host, (cname?.value ?? '').length > 0], 'the CNAME is the host itself, pointing at our edge').toEqual([host, true]);

    const none = await admin().call('sites.domains.verify', { id: added.id });
    expect(code(none), 'verify with no records').toBe('invalid_input');
    expect(message(none), 'names both records').toContain(`TXT record at _madops-challenge.${host}`);
    h.fakes.dns.publish(added.records.filter((r) => r.type === 'CNAME'));
    const noTxt = await admin().call('sites.domains.verify', { id: added.id });
    expect(code(noTxt), 'verify with the CNAME alone').toBe('invalid_input');
    expect(message(noTxt), 'names the TXT record and its value').toContain(`TXT record at _madops-challenge.${host} (${txt?.value ?? ''})`);
    expect(message(noTxt).includes('CNAME record'), 'and not the CNAME, which is there').toBe(false);
    expect(h.fakes.edge.routes(host), 'nothing is bound at the edge').toBe(false);
    expect((await get(`https://${host}/`)).status, 'the host serves nothing yet').toBeGreaterThanOrEqual(400);
    expect(ok<Domain>(await admin().call('sites.domains.get', { id: added.id }), 'reading it').status).toBe('pending');

    h.fakes.dns.publish(added.records.filter((r) => r.type === 'TXT'));
    const verified = ok<Domain>(await admin().call('sites.domains.verify', { id: added.id }), 'verifying with both records');
    expect([verified.status, verified.certificate], 'verified, its certificate issued').toEqual(['verified', 'issued']);
    expect(h.fakes.edge.routes(host), 'bound at the edge').toBe(true);
    const served = await get(`https://${host}/`);
    expect([served.status, served.body.includes(`Domain ${t}`)], 'the domain serves the site').toEqual([200, true]);
  });

  it('verified with its certificate pending, Check again (verify) reads the edge again until the certificate is issued, and the domain serves the site', async () => {
    const t = tag();
    const p = await project();
    await setHome(p, [heading(`Pending ${t}`)]);
    await publish(p);
    const host = `cert-${t}.lifecycle.example`;
    const added = ok<Domain>(await admin().call('sites.domains.add', { projectId: p.id, host }), 'connecting it');
    h.fakes.dns.publish(added.records);
    let state: 'pending' | 'issued' = 'pending';
    const restore = certificates(() => state);
    try {
      const first = ok<Domain>(await admin().call('sites.domains.verify', { id: added.id }), 'verifying');
      expect([first.status, first.certificate], 'verified, the certificate pending').toEqual(['verified', 'pending']);
      const again = ok<Domain>(await admin().call('sites.domains.verify', { id: added.id }), 'Check again while the edge still works on it');
      expect([again.status, again.certificate]).toEqual(['verified', 'pending']);
      state = 'issued';
      const issued = ok<Domain>(await admin().call('sites.domains.verify', { id: added.id }), 'Check again once the edge issued it');
      expect([issued.status, issued.certificate], 'the certificate is issued').toEqual(['verified', 'issued']);
      expect(ok<Domain>(await admin().call('sites.domains.get', { id: added.id }), 'reading it').certificate, 'and kept so').toBe('issued');
    } finally {
      restore();
    }
    const served = await get(`https://${host}/`);
    expect([served.status, served.body.includes(`Pending ${t}`)], 'the domain serves the site').toEqual([200, true]);
  });

  it('a TXT record taken away after the domain is verified with its certificate changes nothing: verify answers it verified and it keeps serving', async () => {
    const t = tag();
    const p = await project();
    await setHome(p, [heading(`Tidy ${t}`)]);
    await publish(p);
    const host = `tidy-${t}.lifecycle.example`;
    const added = ok<Domain>(await admin().call('sites.domains.add', { projectId: p.id, host }), 'connecting it');
    h.fakes.dns.publish(added.records);
    ok(await admin().call('sites.domains.verify', { id: added.id }), 'verifying');
    h.fakes.dns.remove('TXT', `_madops-challenge.${host}`);
    const again = await admin().call('sites.domains.verify', { id: added.id });
    expect(again.ok, `verify after the TXT record went: ${JSON.stringify(again).slice(0, 300)}`).toBe(true);
    expect([ok<Domain>(again, 'verify').status, ok<Domain>(again, 'verify').certificate]).toEqual(['verified', 'issued']);
    expect((await get(`https://${host}/`)).body, 'still served').toContain(`Tidy ${t}`);
  });

  it("regression: Check again on a verified domain whose TXT record was taken away refused as not verified: it reads the edge's issued certificate", async () => {
    const t = tag();
    const p = await project();
    await publish(p);
    const host = `recheck-${t}.lifecycle.example`;
    const added = ok<Domain>(await admin().call('sites.domains.add', { projectId: p.id, host }), 'connecting it');
    h.fakes.dns.publish(added.records);
    let state: 'pending' | 'issued' = 'pending';
    const restore = certificates(() => state);
    try {
      expect(ok<Domain>(await admin().call('sites.domains.verify', { id: added.id }), 'verifying').certificate).toBe('pending');
      h.fakes.dns.remove('TXT', `_madops-challenge.${host}`);
      state = 'issued';
      const again = await admin().call('sites.domains.verify', { id: added.id });
      expect(again.ok, `Check again: ${JSON.stringify(again).slice(0, 400)}`).toBe(true);
      expect(ok<Domain>(again, 'Check again').certificate, 'the certificate the edge issued').toBe('issued');
    } finally {
      restore();
    }
  });

  it('a root domain whose DNS host cannot flatten is sent to www, which serves the site', async () => {
    const t = tag();
    const p = await project();
    await setHome(p, [heading(`Root ${t}`)]);
    await publish(p);
    const root = `root${t}.example`;
    const added = ok<Domain>(await admin().call('sites.domains.add', { projectId: p.id, host: root }), 'connecting the root');
    expect(added.rootMode).toBe('redirect-to-www');
    expect(added.notice ?? '', 'the notice says visitors go to www').toContain(`www.${root}`);
    expect(added.records.map((r) => `${r.type} ${r.host}`).sort(), 'TXT and an address record at the root, CNAME at www').toEqual([`A ${root}`, `CNAME www.${root}`, `TXT _madops-challenge.${root}`]);
    h.fakes.dns.publish(added.records);
    ok(await admin().call('sites.domains.verify', { id: added.id }), 'verifying');
    const sent = await get(`https://${root}/prices?ref=ad`);
    expect([sent.status, sent.headers.get('location')], 'the root sends visitors to www, keeping the path').toEqual([301, `https://www.${root}/prices?ref=ad`]);
    expect((await get(`https://www.${root}/`)).body, 'www serves the site').toContain(`Root ${t}`);
  });

  it('two Sub-accounts proving the same host at the same moment: exactly one holds it, the other hears it is in use, and it is bound once', async () => {
    const acme = await project();
    const birch = await project('Birch');
    for (let round = 0; round < 4; round++) {
      const t = tag();
      const pairs: [string, string][] = [[`race-${t}.example-shop.example`, `race-${t}.example-shop.example`], [`race${t}.example`, `www.race${t}.example`]];
      for (const [acmeHost, birchHost] of pairs) {
        const [a, b] = await Promise.all([admin().call('sites.domains.add', { projectId: acme.id, host: acmeHost }), admin('Birch').call('sites.domains.add', { projectId: birch.id, host: birchHost })]);
        expect([a, b].filter((o) => o.ok).length, `both claims of ${acmeHost} / ${birchHost} are taken, unproven: ${JSON.stringify([a, b]).slice(0, 400)}`).toBe(2);
        const claims = [a, b].map((o) => (o as Outcome & { ok: true }).data as Domain);
        for (const claim of claims) h.fakes.dns.publish(claim.records);
        const [va, vb] = await Promise.all([admin().call('sites.domains.verify', { id: claims[0]?.id }), admin('Birch').call('sites.domains.verify', { id: claims[1]?.id })]);
        expect([va, vb].filter((o) => o.ok).length, `exactly one proof of ${acmeHost} / ${birchHost} holds: ${JSON.stringify([va, vb]).slice(0, 400)}`).toBe(1);
        expect(message(va.ok ? vb : va), 'the other hears it is in use elsewhere').toContain('in use elsewhere');
        const [who, id] = va.ok ? [admin(), claims[0]?.id] : [admin('Birch'), claims[1]?.id];
        const [v1, v2] = await Promise.all([who.call('sites.domains.verify', { id }), who.call('sites.domains.verify', { id })]);
        expect([v1.ok, v2.ok], 'the holder verifying twice at once').toEqual([true, true]);
        const served = `www.race${t}.example`;
        if (acmeHost !== birchHost) expect(h.fakes.edge.hostnames().filter((x) => x.host === served).length, `${served} is bound once`).toBe(1);
        else expect(h.fakes.edge.hostnames().filter((x) => x.host === acmeHost).length, `${acmeHost} is bound once`).toBe(1);
      }
    }
  });
});

describe('an install with no redirect service for roots', () => {
  let bare: Harness;
  beforeAll(async () => {
    bare = await boot({ template: await acceptanceTemplate(), engine: true, sites: { redirectAddress: null } });
  }, 10 * 60_000);
  afterAll(async () => {
    await bare?.close();
  });

  it('regression: a root domain in redirect mode was told to point its A record at a documentation address: no address record is asked for, and the notice says to forward the root to www at the DNS host', async () => {
    const as = rest(bare, ADMIN, 'Acme');
    const p = ok<Project>(await as.call('sites.projects.create', { type: 'website', name: `Bare root ${tag()}` }), 'creating a project');
    const root = `bare${tag()}.example`;
    const added = ok<Domain>(await as.call('sites.domains.add', { projectId: p.id, host: root }), 'connecting a root');
    expect({ mode: added.rootMode, records: added.records.map((r) => `${r.type} ${r.host}`).sort(), forwards: (added.notice ?? '').includes(`forward ${root} to https://www.${root}`) }).toEqual({
      mode: 'redirect-to-www',
      records: [`CNAME www.${root}`, `TXT _madops-challenge.${root}`],
      forwards: true,
    });
  }, 300_000);
});

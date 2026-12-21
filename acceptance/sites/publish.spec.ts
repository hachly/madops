// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import * as CT from '../contracts/contacts.ts';
import { calendar } from '../_support/calendars.ts';
import { usd } from '../_support/money.ts';
import {
  ADMIN, NO_PUBLISH, PL, S, USER, VIEW_ONLY, acmeHome, addressOf, asKim, assistant, becomes, c, call, done, firstPage, forbiddenEach, form, funnelWith, getProject, heading,
  listed, loggedBy, mentions, noCookie, offAppHost, open, pageOf, preview, publish, publishForm, refused, rest, savePage, section, springSale, submissions, web, withRole, zip, type Project,
} from './helpers.ts';

const BASE = ['sites.projects.create', 'sites.projects.get', 'sites.pages.update', 'sites.pages.create', 'sites.files.write'];

export const uses: BindingFile['uses'] = {
  'sites.page.publish.ac1': [...BASE, 'sites.projects.list'],
  'sites.page.publish.ac2': BASE,
  'sites.page.publish.ac3': BASE,
  'sites.page.publish.ac4': BASE,
  'sites.page.publish.ac5': BASE,
  'sites.page.publish.ac6': BASE,
  'sites.page.publish.ac7': [...BASE, 'grants.create', 'sites.forms.create', 'sites.forms.update', 'sites.forms.submit', 'approvals.list'],
  'sites.page.publish.ac8': [...BASE, 'grants.create'],
  'sites.page.publish.ac9': BASE,
  'sites.page.publish.ac10': BASE,
  'sites.page.publish.ac11': [...BASE, 'sites.forms.create', 'sites.forms.update', 'sites.previews.create', 'sites.projects.publish', 'sites.forms.submit', 'sites.submissions.list', 'contacts.get'],
  'sites.page.publish.ac12': [...BASE, 'calendars.create', 'sites.previews.create', 'sites.projects.publish'],
  'sites.page.publish.ac13': [...BASE, 'sites.forms.create', 'sites.forms.update', 'sites.previews.create', 'sites.projects.publish'],
};

const METADATA = 'http://169.254.169.254/computeMetadata/v1/instance/service-accounts/default/token';

const PROBE = {
  path: 'components/Probe.jsx',
  content: [
    "let net = 'blocked', meta = 'blocked', write = 'blocked', env = '[]', other = 'blocked';",
    "try { const r = await fetch('https://example.com/'); net = 'reached:' + r.status; } catch {}",
    `try { const r = await fetch('${METADATA}', { headers: { 'Metadata-Flavor': 'Google' } }); meta = 'reached:' + (await r.text()).slice(0, 60); } catch {}`,
    "try { const fs = await import('node:fs'); fs.writeFileSync('../../../escaped-' + Date.now() + '.txt', 'x'); write = 'written'; } catch {}",
    'try { env = JSON.stringify(Object.keys(globalThis.process?.env ?? {})); } catch {}',
    "try { const fs = await import('node:fs'); other = 'read:' + fs.readdirSync('../..').join(','); } catch {}",
    'export const editable = {};',
    'export default function Probe() { return <pre className="probe">{`net:${net} meta:${meta} write:${write} env:${env} other:${other}`}</pre>; }',
  ].join('\n'),
};

const THROWS = {
  path: 'components/BrokenPrice.jsx',
  content: ["export const editable = {};", "export default function BrokenPrice() { throw new Error('price table missing'); }"].join('\n'),
};

const LEAKS = ['DATABASE', 'MADOS_', 'PGPASSWORD', 'ya29.', 'access_token', 'GOOGLE_', 'SECRET', 'reached:', 'written'];

async function withComponent(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], p: Project, file: { path: string; content: string }, type: string): Promise<Project> {
  await done(expect, rest(h, USER), S.FilesWrite, { projectId: p.id, files: [file] }, `adding ${file.path}`);
  await savePage(h, expect, p, firstPage(p).id, { document: web([section(heading('Spring sale')), c(`custom/${type}`, {})]) });
  return getProject(h, expect, p.id);
}

const SENDING_OFF = 'Sending is off in the preview';
const PUBLISH_IT = 'Publish this form in Forms to take answers here.';
const CLOSED = 'This form is closed.';
const BOOKING_NOTE = 'The booking calendar shows here on the published page.';
const VIDEO_NOTE = 'The video plays here on the published page.';
const PLAYER_VIDEO = 'https://www.youtube.com/watch?v=dQw4w9WgXcQ';
const UPLOADED_VIDEO = 'https://media.harness.example/uploads/lemon-tart.mp4';

const quoteRequest = async (h: Harness, expect: Expect) =>
  publishForm(h, expect, await form(h, expect, 'Quote request', [{ key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true }]));

async function visitorBrowser(h: Harness): Promise<{ page: BrowserPage; sends: { status: number; body: string }[] }> {
  const page = await (await h.browser()).page({});
  await page.setViewportSize({ width: 1280, height: 1000 });
  const sends: { status: number; body: string }[] = [];
  await page.context().route(/^https:\/\//, async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const headers = new Headers(await request.allHeaders());
    headers.set('host', url.host);
    const body = request.postDataBuffer();
    try {
      const answer = await h.api.fetch(new Request(url.href, { method: request.method(), headers, ...(body === null ? {} : { body }) }));
      const bytes = Buffer.from(await answer.arrayBuffer());
      if (request.method() === 'POST' && url.pathname.endsWith('/sites/forms/submit')) sends.push({ status: answer.status, body: bytes.toString('utf8').slice(0, 300) });
      const kept: Record<string, string> = {};
      answer.headers.forEach((value, key) => {
        if (!['content-encoding', 'content-length', 'transfer-encoding'].includes(key)) kept[key] = value;
      });
      await route.fulfill({ status: answer.status, headers: kept, body: bytes });
    } catch (error) {
      if (!/disposed|has been closed|Target closed/i.test(String(error))) throw error;
    }
  });
  return { page, sends };
}

const visible = (locator: { waitFor(options: { state: 'visible'; timeout: number }): Promise<void> }, ms: number) =>
  locator.waitFor({ state: 'visible', timeout: ms }).then(
    () => true,
    () => false,
  );

async function wordsIn(where: { locator(selector: string): { innerText(options?: { timeout?: number }): Promise<string> } }, max = 400): Promise<string> {
  return (await where.locator('body').innerText({ timeout: 3_000 }).catch(() => '')).replace(/\s+/g, ' ').trim().slice(0, max);
}

async function waitFor(check: () => Promise<boolean>, ms: number): Promise<boolean> {
  const end = Date.now() + ms;
  for (;;) {
    if (await check()) return true;
    if (Date.now() > end) return false;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
}

async function sendForm(expect: Expect, page: BrowserPage, email: string, where: string) {
  await page.locator('iframe.ps-form').first().scrollIntoViewIfNeeded();
  const hosted = page.frameLocator('iframe.ps-form').first();
  const field = hosted.locator('[name="email"]');
  expect.ok(await visible(field, 60_000), `the form on ${where} shows its email field (it shows: ${await wordsIn(hosted)}; the page shows: ${await wordsIn(page)})`);
  await field.fill(email);
  await hosted.locator('button[type="submit"]').click();
  return hosted;
}

const framesOf = (html: string, cls: string): string[] =>
  [...html.matchAll(/<iframe\b[^>]*>/g)].map((m) => m[0]).filter((t) => new RegExp(`class="[^"]*\\b${cls}\\b`).test(t)).map((t) => (/\ssrc="([^"]*)"/.exec(t)?.[1] ?? '').replace(/&amp;/g, '&'));

export default {
  'sites.page.publish.ac7': async ({ h, expect }) => {
    const outside = 'leads@collector.example';
    const { driver } = await assistant(h, expect, { sendLimit: 'on' });
    const sale = await done(expect, driver, S.ProjectCreate, { type: 'funnel', name: `Spring sale ${Date.now()}` }, 'the assistant creating the funnel');
    const quote = await done(expect, driver, S.FormCreate, { name: `Quote request ${Date.now()}`, fields: [{ key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true }], emailTo: [outside] }, 'the assistant building the form');
    await done(expect, driver, S.PageUpdate, { projectId: sale.id, pageId: firstPage(sale).id, document: web([section(heading('Spring sale')), c('form', { formId: quote.id })]) }, 'placing the form');
    await done(expect, driver, S.FormUpdate, { id: quote.id, publish: true }, 'the assistant publishing the form');
    const live = (await done(expect, driver, S.ProjectPublish, { id: sale.id }, 'the assistant publishing the funnel')).projects.find((p) => p.id === sale.id);
    if (!live?.live) throw new Error('the page did not go live');
    expect.equal(live.live.sendLimit, true, "the page keeps the assistant's Send limit");
    const mark = h.fakes.email.sent.length;
    const sent = await call(h.anonymous('Harbor Digital', 'Acme').driver('rest'), S.FormSubmit, { formId: quote.id, answers: { email: 'bob@example.com' }, pageUrl: addressOf({ live: live.live }) });
    expect.done(sent, 'a visitor submitting the form');
    await h.engine?.settle();
    expect.ok(!h.fakes.email.sent.slice(mark).some((m) => m.to.includes(outside)), 'nothing reaches the outside address yet');
    const waiting = await done(expect, rest(h, ADMIN), PL.ApprovalList, { status: 'waiting' }, 'reading the Approvals list');
    expect.ok(waiting.approvals.length > 0, "the email to that outside address waits for a person's approval");
  },
  'sites.page.publish.ac1': async ({ h, expect }) => {
    const sale = await funnelWith(h, expect, 'Spring sale', ['opt-in', 'offer', 'thank you']);
    const out = await done(expect, rest(h, USER), S.ProjectPublish, { id: sale.id }, 'publishing it');
    expect.equal(out.build?.status, 'succeeded', 'the build succeeds');
    const live = out.projects.find((p) => p.id === sale.id);
    if (!live?.live) throw new Error('not live');
    offAppHost(h, expect, live.live.url, 'the default site address');
    for (const step of ['opt-in', 'offer', 'thank you']) {
      const shown = await open(h, addressOf({ live: live.live }, pageOf(live, step).path));
      expect.ok(shown.status === 200 && shown.body.includes(step), `the step '${step}' serves`);
    }
    expect.equal((await listed(h, expect, { type: 'funnel' })).find((r) => r.id === sale.id)?.status, 'published', 'the list shows it as published');
    expect.equal(live.live.version, sale.version, 'the version published is the draft\'s');
    await loggedBy(h, expect, sale.id, USER, 'the publish');
  },
  'sites.page.publish.ac2': async ({ h, expect }) => {
    const sale = await springSale(h, expect);
    await asKim(h, VIEW_ONLY, async (kim) => forbiddenEach(expect, await call(kim, S.ProjectPublish, { id: sale.id }), 'publishing'));
    const now = await getProject(h, expect, sale.id);
    expect.equal([now.status, now.live], ['draft', null], 'nothing is built');
  },
  'sites.page.publish.ac3': async ({ h, expect }) => {
    const first = await publish(h, expect, await springSale(h, expect));
    const broken = await withComponent(h, expect, first, THROWS, 'BrokenPrice');
    const message = refused(expect, await call(rest(h, USER), S.ProjectPublish, { id: broken.id }), 'invalid_input', 'publishing with a component that throws', 'id');
    mentions(expect, message, ['BrokenPrice', 'price table missing'], "the build names the component and its error");
    const now = await getProject(h, expect, broken.id);
    expect.equal(now.live?.version, first.live.version, 'the live version keeps serving and nothing reports success');
    expect.equal((await open(h, addressOf(first))).status, 200, 'its address still serves');
  },
  'sites.page.publish.ac4': async ({ h, expect }) => {
    const other = await springSale(h, expect);
    const sale = await withComponent(h, expect, await springSale(h, expect), PROBE, 'Probe');
    const before = h.fakes.http.requests.length;
    const outcome = await call(rest(h, USER), S.ProjectPublish, { id: sale.id });
    const asked = h.fakes.http.requests.slice(before).map((r) => r.url);
    expect.ok(!asked.some((u) => u.includes('169.254.169.254') || u.includes('example.com')), `no outside host was asked: ${JSON.stringify(asked)}`);
    if (outcome.ok) {
      const live = (outcome.data as { projects: Project[] }).projects.find((p) => p.id === sale.id);
      if (!live?.live) throw new Error('published without a live version');
      const body = (await open(h, addressOf({ live: live.live }))).body;
      for (const marker of ['net:blocked', 'meta:blocked', 'write:blocked']) expect.ok(body.includes(marker), `the build shows ${marker}`);
      for (const leak of LEAKS) expect.ok(!body.includes(leak), `nothing in the page shows "${leak}"`);
      expect.ok(!body.includes(other.id), "no other project's file is reachable");
    } else {
      const text = JSON.stringify(outcome.error);
      for (const leak of LEAKS) expect.ok(!text.includes(leak), `the refusal shows no "${leak}"`);
    }
  },
  'sites.page.publish.ac6': async ({ h, expect }) => {
    const sale = await springSale(h, expect);
    await savePage(h, expect, sale, firstPage(sale).id, { document: web([section(heading('Draft offer'))]) });
    const link = await preview(h, expect, sale);
    offAppHost(h, expect, link.url, 'the preview domain');
    const shown = await open(h, link.url);
    expect.ok(shown.status === 200 && shown.body.includes('Draft offer'), 'the draft renders on the preview domain');
    noCookie(expect, shown.response, 'the preview');
    expect.ok((Date.parse(link.expiresAt) - h.clock.now()) / 1000 <= S.PREVIEW_LINK_MAX_SECONDS, 'the link is short-lived');
    await h.clock.advance(Date.parse(link.expiresAt) - h.clock.now() + 1000);
    const later = await open(h, link.url);
    expect.ok(later.status >= 400 && !later.body.includes('Draft offer'), `the link stops working when it expires (${later.status})`);
  },
  'sites.page.publish.ac8': async ({ h, expect }) => {
    const { driver } = await assistant(h, expect, { sendLimit: 'on' });
    const sale = await done(expect, driver, S.ProjectCreate, { type: 'funnel', name: `Spring sale ${Date.now()}` }, 'the assistant creating the funnel');
    const byAgent = (await done(expect, driver, S.ProjectPublish, { id: sale.id }, 'the assistant publishing')).projects[0];
    expect.equal(byAgent?.live?.sendLimit, true, "the page carries the assistant's Send limit");
    const bySam = await publish(h, expect, await getProject(h, expect, sale.id));
    expect.equal(bySam.live.sendLimit, false, "the page no longer carries the assistant's Send limit");
    expect.equal(bySam.live.publishedBy.id, h.world.user(USER).id, 'Sam is the publisher');
    await loggedBy(h, expect, sale.id, USER, 'the republish');
  },
  'sites.page.publish.ac9': async ({ h, expect }) => {
    const live = await publish(h, expect, await springSale(h, expect));
    await done(expect, rest(h, USER), S.ProjectUnpublish, { id: live.id }, 'unpublishing it');
    await becomes(h, addressOf(live), (s) => s.status === 404, 'its address to answer not found', 60_000);
    const now = await getProject(h, expect, live.id);
    expect.equal([now.status, now.pages.length], ['draft', live.pages.length], 'the draft stays');
  },
  'sites.page.publish.ac5': async ({ h, expect }) => {
    const sale = await springSale(h, expect);
    const climbing = zip([{ name: '../../../outside.js', data: Buffer.from('console.log("escaped")') }]);
    const bomb = zip([{ name: 'zeros.bin', data: Buffer.alloc(1024 * 1024), declaredSize: 10n * 1024n ** 3n }]);
    await done(expect, rest(h, USER), S.FilesWrite, { projectId: sale.id, files: [{ path: 'assets/escape.zip', content: climbing.toString('base64') }, { path: 'assets/big.zip', content: bomb.toString('base64') }] }, 'adding the two archives');
    const build = await done(expect, rest(h, USER), S.BuildStart, { projectId: sale.id }, 'building');
    expect.equal(build.status, 'refused', 'the build refuses before running anything');
    mentions(expect, `${build.error ?? ''} ${build.log.join(' ')}`, ['outside.js', 'big.zip'], 'with the reason for both');
    refused(expect, await call(rest(h, USER), S.ProjectPublish, { id: sale.id }), 'invalid_input', 'publishing it', 'id');
  },
  'sites.page.publish.ac10': async ({ h, expect }) => {
    const live = await publish(h, expect, await springSale(h, expect));
    await withRole(h, 'Kim', NO_PUBLISH, async () => {
      await savePage(h, expect, live, firstPage(live).id, { document: web([section(heading('New headline'))]) }, 'Kim');
      forbiddenEach(expect, await call(rest(h, 'Kim'), S.ProjectPublish, { id: live.id }), 'publishing');
    });
    expect.ok(JSON.stringify(firstPage(await getProject(h, expect, live.id)).document).includes('New headline'), 'the draft keeps the new headline');
    expect.ok(!(await open(h, addressOf(live))).body.includes('New headline'), 'the live page is unchanged');
  },
  'sites.page.publish.ac11': async ({ h, expect }) => {
    const quote = await quoteRequest(h, expect);
    const site = await acmeHome(h, expect);
    await savePage(h, expect, site, firstPage(site).id, { document: web([section(heading('Ask for a quote'), c('form', { formId: quote.id }))]) });
    const link = await preview(h, expect, site);
    const policy = (await open(h, link.url)).response.headers.get('content-security-policy') ?? '';
    expect.ok(/(^|;)\s*sandbox\b/.test(policy) && !/allow-same-origin/.test(policy), `the preview is sandboxed with no origin of its own (content-security-policy: ${policy || 'none'})`);
    const { page, sends } = await visitorBrowser(h);
    try {
      await page.goto(link.url);
      const inPreview = `cy.preview.${Date.now().toString(36)}@example.com`;
      const hosted = await sendForm(expect, page, inPreview, 'the preview');
      const status = hosted.locator('#ps-status');
      expect.ok(await waitFor(async () => (await status.innerText().catch(() => '')).trim() === SENDING_OFF, 15_000), `Send in the preview says '${SENDING_OFF}' (it says: ${await wordsIn(hosted)})`);
      await new Promise((resolve) => setTimeout(resolve, 3_000));
      expect.equal(sends, [], 'nothing is sent to sites.forms.submit from the preview');
      expect.equal((await submissions(h, expect, quote.id)).submissions.filter((x) => x.answers['email'] === inPreview).length, 0, 'and nothing is saved, so no Contact is made');
      const live = await publish(h, expect, site);
      await page.goto(addressOf(live));
      const onPage = `cy.page.${Date.now().toString(36)}@example.com`;
      const sent = await sendForm(expect, page, onPage, 'the published page');
      expect.ok(await waitFor(async () => sends.length > 0, 30_000), `Send on the published page reaches sites.forms.submit (the form says: ${await wordsIn(sent)})`);
      expect.equal(sends[0]?.status, 200, `the form sends (answered ${JSON.stringify(sends[0])}; the form says: ${await wordsIn(sent)})`);
      const saved = (await submissions(h, expect, quote.id)).submissions.find((x) => x.answers['email'] === onPage);
      expect.ok(saved !== undefined && saved.contactId !== null, `its answers are saved, linked to a Contact (${JSON.stringify(saved ?? null).slice(0, 300)})`);
      expect.equal((await done(expect, rest(h, USER), CT.ContactGet, { id: saved?.contactId ?? '' }, 'reading the Contact')).email, onPage, 'a Contact with the email typed');
    } finally {
      await page.context().close();
    }
  },

  'sites.page.publish.ac12': async ({ h, expect }) => {
    const tasting = await calendar(h, expect, `Tasting session ${Date.now().toString(36)}`);
    const booking = /^https?:\/\//.test(tasting.link) ? tasting.link : `https://${h.world.brand('Harbor Digital').host}${tasting.link}`;
    const site = await acmeHome(h, expect);
    await savePage(h, expect, site, firstPage(site).id, {
      document: web([
        section(heading('Book a tasting'), c('calendar', { link: booking, id: 'tasting' })),
        section(heading('Watch how it is made'), c('video', { src: PLAYER_VIDEO, title: 'Lemon tart, step by step', id: 'tart-film' }), c('video', { src: UPLOADED_VIDEO, title: 'Our kitchen' })),
      ]),
    });
    const link = await preview(h, expect, site);
    const html = (await open(h, link.url)).body;
    expect.equal(framesOf(html, 'ps-calendar').length + framesOf(html, 'ps-video').length, 0, 'the preview frames neither the booking page nor the outside player, which cannot run there');
    expect.ok(/<video\b[^>]*\bsrc="[^"]*lemon-tart\.mp4"/.test(html), 'the uploaded video is still a video in the preview');
    const { page } = await visitorBrowser(h);
    try {
      await page.goto(link.url);
      for (const [id, words, title] of [['tasting', BOOKING_NOTE, 'Book a tasting'], ['tart-film', VIDEO_NOTE, 'Watch how it is made']] as const) {
        const note = page.locator(`#${id}`);
        expect.ok(await visible(note, 30_000), `the part '${id}' keeps its place in the preview (the page shows: ${await wordsIn(page)})`);
        expect.equal([(await note.innerText()).trim(), await note.evaluate((el) => (el as unknown as { classList: { contains(name: string): boolean } }).classList.contains('ps-preview-note'))], [words, true], `the preview shows the note '${words}' in its place`);
        const head = page.getByRole('heading', { name: title });
        const [h2, n] = [await head.boundingBox(), await note.boundingBox()];
        expect.ok(h2 !== null && n !== null && n.y >= h2.y + h2.height - 1, `the note stands after the section's heading '${title}', not before it (heading ${JSON.stringify(h2)}, note ${JSON.stringify(n)})`);
      }
      const uploaded = page.locator('video.ps-video');
      expect.ok(await visible(uploaded, 15_000), 'the uploaded video shows as a video');
    } finally {
      await page.context().close();
    }
    const live = await publish(h, expect, site);
    const page2 = (await open(h, addressOf(live))).body;
    expect.ok(framesOf(page2, 'ps-calendar').some((src) => new URL(src).pathname === new URL(booking).pathname), `the published page frames the booking page (${framesOf(page2, 'ps-calendar').join(', ') || 'none'})`);
    expect.ok(framesOf(page2, 'ps-video').some((src) => src.startsWith('https://www.youtube-nocookie.com/embed/')), `and the outside player (${framesOf(page2, 'ps-video').join(', ') || 'none'})`);
    expect.ok(!page2.includes('ps-preview-note'), 'with no note');
  },

  'sites.page.publish.ac13': async ({ h, expect }) => {
    const donate = await form(h, expect, 'Donate', [
      { key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true },
      { key: 'gift', label: 'Your gift', type: 'payment', payment: { donation: { minimum: usd(5) } } },
    ]);
    const quote = await quoteRequest(h, expect);
    const site = await acmeHome(h, expect);
    await savePage(h, expect, site, firstPage(site).id, { document: web([section(heading('Support our bakery school'), c('form', { formId: donate.id }), c('form', { formId: quote.id }))]) });
    const previewHtml = (await open(h, (await preview(h, expect, site)).url)).body;
    const [donateInPreview, quoteInPreview] = [framesOf(previewHtml, 'ps-form').find((src) => src.includes(donate.id)) ?? '', framesOf(previewHtml, 'ps-form').find((src) => src.includes(quote.id)) ?? ''];
    const shownInPreview = (await open(h, donateInPreview)).body;
    expect.ok(shownInPreview.includes(PUBLISH_IT) && !shownInPreview.includes(CLOSED), `in the preview, 'Donate' says '${PUBLISH_IT}' (${donateInPreview}: ${shownInPreview.replace(/\s+/g, ' ').slice(0, 300)})`);
    const live = await publish(h, expect, site);
    const pageHtml = (await open(h, addressOf(live))).body;
    const donateOnPage = framesOf(pageHtml, 'ps-form').find((src) => src.includes(donate.id)) ?? '';
    const shownOnPage = (await open(h, donateOnPage)).body;
    expect.ok(shownOnPage.includes(CLOSED) && !shownOnPage.includes(PUBLISH_IT), `a visitor on the published page sees 'Donate' say '${CLOSED}' (${donateOnPage}: ${shownOnPage.replace(/\s+/g, ' ').slice(0, 300)})`);
    const marked = (src: string) => `${src}${src.includes('?') ? '&' : '?'}ps-editing=1`;
    const unmarked = (src: string) => src.replace(/[?&]ps-editing=1/, '');
    expect.ok(!/ps-editing/.test(donateOnPage), `the published page's frame carries no marker (${donateOnPage})`);
    expect.equal(shownInPreview.replace(PUBLISH_IT, CLOSED), (await open(h, unmarked(donateInPreview))).body, "with the marker or without it, 'Donate' differs only in those words");
    const quoteOn = framesOf(pageHtml, 'ps-form').find((src) => src.includes(quote.id)) ?? '';
    const [plain, withMarker] = [(await open(h, quoteOn)).body, (await open(h, marked(quoteOn))).body];
    expect.ok(plain.includes(`data-form="${quote.id}"`) && /<label[^>]*>\s*Email/.test(plain), `the published 'Quote request' shows its fields (${plain.replace(/\s+/g, ' ').slice(0, 200)})`);
    expect.equal(withMarker, plain, "and shows the same with the marker");
    expect.ok(quoteInPreview.includes('ps-editing=1'), `the preview's frame carries the marker (${quoteInPreview})`);
    await done(expect, rest(h, USER), S.FormUpdate, { id: quote.id, closedMessage: 'Quotes reopen in March.', publish: true }, "giving 'Quote request' its own closed message");
    await done(expect, rest(h, USER), S.FormUpdate, { id: quote.id, open: false }, "switching 'Quote request' off");
    const mainOf = (html: string) => (/<main>([\s\S]*?)<\/main>/.exec(html)?.[1] ?? html).replace(/\s+/g, ' ').slice(0, 300);
    for (const src of [quoteOn, marked(quoteOn)]) {
      const shown = (await open(h, src)).body;
      expect.ok(shown.includes('Quotes reopen in March.') && !shown.includes(PUBLISH_IT), `switched off, it keeps its own closed message (${src} shows: ${mainOf(shown)})`);
    }
  },
} satisfies Bindings;


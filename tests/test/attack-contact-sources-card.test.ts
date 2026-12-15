// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ROLE_ACTIONS, type RoleAction } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import { boot, type Driver, type Harness } from '../src/index.ts';
import { asRole, code, ok, rest } from './attack-records.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const ADMIN = 'Acme Admin';
const admin = (): Driver => rest(h, ADMIN, 'Acme');
const tag = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const NEW_YORK = { address: '72.229.28.185', country: 'US', region: 'New York', city: 'New York', userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) Firefox/131.0', brand: 'Harbor Digital', subAccount: 'Acme' };

interface Touch {
  at: string;
  source: string;
  via: string;
  page: string | null;
  referrer: string | null;
  utm: { source: string | null; medium: string | null; campaign: string | null; term: string | null; content: string | null };
  clickId: string | null;
  clickKind: string | null;
  throughId: string | null;
}
interface Sources {
  contactId: string;
  first: Touch | null;
  latest: Touch | null;
  touches: Touch[];
}

function rightsBut(without: string | null): Record<string, readonly RoleAction[]> {
  const modules = [...new Set(h.registry.tools.map((t) => t.permission?.module).filter((m): m is string => typeof m === 'string'))];
  return Object.fromEntries(modules.filter((m) => m !== without).map((m) => [m, ROLE_ACTIONS]));
}

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let at = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > at) {
        at = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'contact-sources-card');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function practiceSite(): Promise<{ formId: string; home: string }> {
  const t = tag();
  const form = ok<{ id: string }>(
    await admin().call('sites.forms.create', {
      name: `Book a consultation ${t}`,
      fields: [
        { key: 'name', label: 'Name', type: 'text', mapTo: 'contact.name' },
        { key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true },
      ],
    }),
    'the consultation form',
  );
  ok(await admin().call('sites.forms.update', { id: form.id, publish: true }), 'publishing the form');
  const site = ok<{ id: string; pages: { id: string }[] }>(await admin().call('sites.projects.create', { type: 'website', name: `Bayside Dental ${t}` }), 'the site');
  const page = site.pages[0];
  if (!page) throw new Error('the site has no page');
  ok(
    await admin().call('sites.pages.update', {
      projectId: site.id,
      pageId: page.id,
      document: { format: 1, kind: 'web', body: [{ type: 'section', props: {}, children: [{ type: 'heading', props: { text: 'Bayside Dental' } }, { type: 'form', props: { formId: form.id } }] }] },
    }),
    'the home page with the form',
  );
  const live = ok<{ projects: { id: string; live: { url: string } | null }[] }>(await admin().call('sites.projects.publish', { id: site.id }), 'publishing the site').projects.find((p) => p.id === site.id)?.live;
  if (!live) throw new Error('the site has no live address');
  return { formId: form.id, home: live.url };
}

const landing = (home: string, query: string) => {
  const url = new URL(home);
  url.search = query;
  return url.href;
};

async function sourcesOf(contactId: string, ready: (s: Sources) => boolean, who = ADMIN): Promise<Sources> {
  let last = ok<Sources>(await rest(h, who, 'Acme').call('attribution.get', { contactId }), "reading the Contact's sources");
  for (let i = 0; i < 120 && !ready(last); i++) {
    await sleep(250);
    last = ok<Sources>(await rest(h, who, 'Acme').call('attribution.get', { contactId }), "reading the Contact's sources");
  }
  return last;
}

async function lowContrast(page: BrowserPage, selector: string, min = 4.5): Promise<string[]> {
  return page.evaluate(
    ({ selector, min }) => {
      interface Canvas2d {
        fillStyle: string;
        clearRect(x: number, y: number, w: number, h: number): void;
        fillRect(x: number, y: number, w: number, h: number): void;
        getImageData(x: number, y: number, w: number, h: number): { data: ArrayLike<number> };
      }
      interface El {
        textContent: string | null;
        tagName: string;
        parentElement: El | null;
        getAttribute(name: string): string | null;
      }
      const doc = (globalThis as unknown as { document: { createElement(tag: 'canvas'): { getContext(kind: '2d'): Canvas2d | null }; querySelectorAll(s: string): ArrayLike<El> } }).document;
      const view = globalThis as unknown as { getComputedStyle(el: El): { color: string; backgroundColor: string } };
      const ctx = doc.createElement('canvas').getContext('2d');
      if (!ctx) return ['no canvas to read colours with'];
      type Rgba = [number, number, number, number];
      const rgba = (color: string): Rgba => {
        ctx.clearRect(0, 0, 1, 1);
        ctx.fillStyle = '#000';
        ctx.fillStyle = color;
        ctx.fillRect(0, 0, 1, 1);
        const d = ctx.getImageData(0, 0, 1, 1).data;
        return [d[0] ?? 0, d[1] ?? 0, d[2] ?? 0, (d[3] ?? 0) / 255];
      };
      const lum = ([r, g, b]: Rgba) => {
        const f = (v: number) => {
          const s = v / 255;
          return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
        };
        return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
      };
      const out: string[] = [];
      for (const el of Array.from(doc.querySelectorAll(selector))) {
        const words = el.textContent?.trim() ?? '';
        if (!words) continue;
        let bg: Rgba = [255, 255, 255, 1];
        for (let n: El | null = el; n; n = n.parentElement) {
          const c = rgba(view.getComputedStyle(n).backgroundColor);
          if (c[3] > 0.5) {
            bg = c;
            break;
          }
        }
        const a = lum(rgba(view.getComputedStyle(el).color));
        const b = lum(bg);
        const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
        if (ratio < min) out.push(`${el.getAttribute('data-testid') ?? el.tagName}: ${ratio.toFixed(2)} ("${words.slice(0, 40)}")`);
      }
      return out;
    },
    { selector, min },
  );
}

async function actionsTab(who: string, contactId: string, theme: 'light' | 'dark', width: number): Promise<BrowserPage> {
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize({ width, height: width < 600 ? 844 : 900 });
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(browser.path('Acme', `contacts/${contactId}`));
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  await page.getByTestId('detail-tab-actions').click({ timeout: 30_000 });
  await page.getByTestId('opportunities-card').first().waitFor({ state: 'visible', timeout: 30_000 });
  return page;
}

const text = async (page: BrowserPage, scope: string, testId: string, nth = 0): Promise<string> =>
  ((await page.locator(`[data-testid="${scope}"] [data-testid="${testId}"]`).nth(nth).innerText({ timeout: 10_000 })) ?? '').trim();
const titleOf = async (page: BrowserPage, scope: string, testId: string): Promise<string | null> => page.locator(`[data-testid="${scope}"] [data-testid="${testId}"]`).first().getAttribute('title', { timeout: 10_000 });

describe("a Contact's Attribution card", () => {
  let contactId = '';
  let sources: Sources;
  const t = tag();
  const gclid = `Cj0KCQiA${t}EAAYASAAEgK`;
  const fbclid = `IwAR2${t}Zp9xQ`;
  const springCampaign = `spring-whitening-${t}`;
  const newsletterCampaign = `june-checkup-${t}`;
  const summerCampaign = `summer-smile-${t}`;
  let firstPage = '';
  let latestPage = '';

  beforeAll(async () => {
    const { formId, home } = await practiceSite();
    const visitor = h.visitor(NEW_YORK).driver;
    const email = `priya.raman.${t}@baysidedental.example`;
    firstPage = landing(home, `utm_source=google&utm_medium=cpc&utm_campaign=${springCampaign}&utm_term=teeth+whitening&utm_content=smile-ad-b&gclid=${gclid}`);
    const device = ok<{ visitorToken: string | null }>(await visitor.call('sites.visits.record', { url: firstPage }), 'landing from the Google ad').visitorToken;
    expect(device, 'guard: a New York visitor, where no banner asks, keeps a device token').not.toBeNull();
    const sent = ok<{ submissionId: string | null }>(
      await visitor.call('sites.forms.submit', { formId, answers: { name: 'Priya Raman', email }, pageUrl: firstPage, ...(device ? { deviceToken: device } : {}) }),
      'booking a consultation through the form',
    );
    if (!sent.submissionId) throw new Error('the form kept no submission');
    const submission = ok<{ contactId: string | null }>(await admin().call('sites.submissions.get', { id: sent.submissionId }), 'reading the submission');
    if (!submission.contactId) throw new Error('the submission made no Contact');
    contactId = submission.contactId;
    await sleep(1_500);
    ok(await visitor.call('sites.visits.record', { url: landing(home, `utm_source=newsletter&utm_medium=email&utm_campaign=${newsletterCampaign}`), ...(device ? { visitorToken: device } : {}) }), 'coming back from the newsletter');
    await sleep(1_500);
    latestPage = landing(home, `utm_source=facebook&utm_medium=paid_social&utm_campaign=${summerCampaign}&fbclid=${fbclid}`);
    ok(await visitor.call('sites.visits.record', { url: latestPage, ...(device ? { visitorToken: device } : {}) }), 'landing from the Meta ad');
    await sleep(1_500);
    ok(await visitor.call('sites.forms.submit', { formId, answers: { name: 'Priya Raman', email }, pageUrl: latestPage, ...(device ? { deviceToken: device } : {}) }), 'sending the form again');
    sources = await sourcesOf(contactId, (s) => s.touches.length >= 4 && s.latest?.clickId === fbclid);
    homeAddress = home;
  }, 5 * 60_000);
  let homeAddress = '';

  it('guard: attribution.get answers the Google ad first, the Meta ad latest and every touch, as the setup made them', () => {
    expect({
      first: { via: sources.first?.via, utm: sources.first?.utm, clickId: sources.first?.clickId, clickKind: sources.first?.clickKind, page: (sources.first?.page ?? '').startsWith(homeAddress) },
      latest: { via: sources.latest?.via, utm: sources.latest?.utm, clickId: sources.latest?.clickId, clickKind: sources.latest?.clickKind },
      touches: sources.touches.map((x) => [x.via, x.utm.campaign]),
    }).toEqual({
      first: { via: 'form', utm: { source: 'google', medium: 'cpc', campaign: springCampaign, term: 'teeth whitening', content: 'smile-ad-b' }, clickId: gclid, clickKind: 'gclid', page: true },
      latest: { via: 'form', utm: { source: 'facebook', medium: 'paid_social', campaign: summerCampaign, term: null, content: null }, clickId: fbclid, clickKind: 'fbclid' },
      touches: [
        ['form', springCampaign],
        ['visit', newsletterCampaign],
        ['visit', summerCampaign],
        ['form', summerCampaign],
      ],
    });
  });

  for (const theme of ['light', 'dark'] as const) {
    for (const [size, width] of [
      ['desktop', 1440],
      ['phone', 390],
    ] as const) {
      it(`shows the first source with the Google ad's UTM values and click, the latest with the Meta ad's, and every touch in order (${theme}, ${size})`, async () => {
        const page = await actionsTab(ADMIN, contactId, theme, width);
        try {
          const card = page.getByTestId('contact-sources');
          await card.getByTestId('contact-sources-first').waitFor({ state: 'visible', timeout: 30_000 });
          await card.scrollIntoViewIfNeeded();
          const first = 'contact-sources-first';
          const latest = 'contact-sources-latest';
          const shown = {
            heading: (await card.getByRole('heading').first().innerText()).trim(),
            first: {
              source: await text(page, first, 'contact-sources-source', 0),
              way: await text(page, first, 'contact-sources-way'),
              page: await titleOf(page, first, 'contact-sources-page'),
              utmSource: await text(page, first, 'contact-sources-source', 1),
              medium: await text(page, first, 'contact-sources-medium'),
              campaign: await text(page, first, 'contact-sources-campaign'),
              term: await text(page, first, 'contact-sources-term'),
              content: await text(page, first, 'contact-sources-content'),
              click: await text(page, first, 'contact-sources-click'),
              network: (await page.locator(`[data-testid="${first}"]`).innerText()).includes('Google Ads'),
            },
            latest: {
              source: await text(page, latest, 'contact-sources-source', 0),
              utmSource: await text(page, latest, 'contact-sources-source', 1),
              medium: await text(page, latest, 'contact-sources-medium'),
              campaign: await text(page, latest, 'contact-sources-campaign'),
              term: await page.locator(`[data-testid="${latest}"] [data-testid="contact-sources-term"]`).count(),
              click: await text(page, latest, 'contact-sources-click'),
              network: (await page.locator(`[data-testid="${latest}"]`).innerText()).includes('Meta ads'),
              sameAsFirst: (await page.locator(`[data-testid="${latest}"]`).innerText()).includes('Same as the first source'),
            },
          };
          expect(shown).toEqual({
            heading: 'Attribution',
            first: { source: sources.first?.source, way: 'Form', page: sources.first?.page, utmSource: 'google', medium: 'cpc', campaign: springCampaign, term: 'teeth whitening', content: 'smile-ad-b', click: gclid, network: true },
            latest: { source: sources.latest?.source, utmSource: 'facebook', medium: 'paid_social', campaign: summerCampaign, term: 0, click: fbclid, network: true, sameAsFirst: false },
          });
          const every = card.getByTestId('contact-sources-every');
          expect((await every.innerText()).trim()).toBe(`Show every touch (${sources.touches.length})`);
          await every.click();
          const rows = card.getByTestId('contact-sources-touch');
          await rows.first().waitFor({ state: 'visible', timeout: 10_000 });
          const ways: Record<string, string> = { form: 'Form', visit: 'Website visit', call: 'Phone call' };
          const listed = await rows.evaluateAll((els) => els.map((el) => ((el as unknown as { innerText: string }).innerText ?? '').replace(/\s+/g, ' ').trim()));
          expect(listed.length, 'one row per touch').toBe(sources.touches.length);
          for (const [i, touch] of sources.touches.entries()) {
            expect(listed[i] ?? '', `touch ${i + 1} in order: its way`).toContain(ways[touch.via] ?? touch.via);
            if (touch.page) expect(listed[i] ?? '', `touch ${i + 1}: its page`).toContain(touch.page.slice(0, 30));
          }
          expect((await every.innerText()).trim()).toBe('Hide touches');
          await page.waitForTimeout(300);
          await card.screenshot({ path: join(shotDir(), `card-${theme}-${size}.png`) }).catch(() => undefined);
          await page.screenshot({ path: join(shotDir(), `page-${theme}-${size}.png`), fullPage: false }).catch(() => undefined);
          const box = await card.boundingBox();
          const viewport = page.viewportSize();
          expect(box && viewport ? { left: box.x >= -1, right: box.x + box.width <= viewport.width + 1 } : null, 'the card fits the screen').toEqual({ left: true, right: true });
          const overflow = await page.evaluate(() => {
            const d = (globalThis as unknown as { document: { documentElement: { scrollWidth: number; clientWidth: number } } }).document.documentElement;
            return d.scrollWidth - d.clientWidth;
          });
          expect(overflow, 'the page does not scroll sideways').toBeLessThanOrEqual(1);
          expect(await lowContrast(page, '[data-testid="contact-sources"] h3, [data-testid="contact-sources"] [data-testid^="contact-sources-"]:not([data-testid="contact-sources-touches"]):not([data-testid="contact-sources-touch"]):not(section)'), 'text that does not read').toEqual([]);
        } finally {
          await page.context().close().catch(() => undefined);
        }
      }, 180_000);
    }
  }

  it('a Role with every right but Reporting view sees no card, and no answer the page receives holds the touches; the same Role with Reporting sees it', async () => {
    await asRole(h, 'Kim', { rights: rightsBut(null) }, async () => {
      const page = await actionsTab('Kim', contactId, 'light', 1440);
      try {
        await page.getByTestId('contact-sources').getByTestId('contact-sources-first').waitFor({ state: 'visible', timeout: 30_000 });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
    await asRole(h, 'Kim', { rights: rightsBut('reporting') }, async () => {
      expect(code(await rest(h, 'Kim', 'Acme').call('attribution.get', { contactId })), 'attribution.get refused').toBe('forbidden');
      const page = await browser.page({ as: 'Kim', subAccount: 'Acme' });
      const answers: Promise<{ url: string; body: string }>[] = [];
      page.on('response', (response) => {
        const url = response.url();
        if (url.includes('/api/')) answers.push(response.text().then((body) => ({ url, body }), () => ({ url, body: '' })));
      });
      try {
        await page.setViewportSize({ width: 1440, height: 900 });
        await page.goto(browser.path('Acme', `contacts/${contactId}`));
        await page.getByTestId('detail-tab-actions').click({ timeout: 30_000 });
        await page.getByTestId('opportunities-card').first().waitFor({ state: 'visible', timeout: 30_000 });
        await page.waitForLoadState('networkidle').catch(() => undefined);
        await page.waitForTimeout(1_500);
        const tab = (await page.getByRole('tabpanel').innerText().catch(() => '')).replace(/\s+/g, ' ');
        await page.screenshot({ path: join(shotDir(), 'no-reporting-actions.png') }).catch(() => undefined);
        const got = await Promise.all(answers);
        const leaks = got.filter((a) => [gclid, fbclid, newsletterCampaign, summerCampaign].some((marker) => a.body.includes(marker))).map((a) => new URL(a.url).pathname);
        expect({
          card: await page.getByTestId('contact-sources').count(),
          words: ['First source', 'Latest source', 'Show every touch'].filter((w) => tab.includes(w)),
          attributionCalls: got.filter((a) => /attribution/i.test(new URL(a.url).pathname)).map((a) => `${new URL(a.url).pathname} ${a.body.slice(0, 120)}`),
          leaks,
        }).toEqual({ card: 0, words: [], attributionCalls: [], leaks: [] });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
  }, 240_000);
});

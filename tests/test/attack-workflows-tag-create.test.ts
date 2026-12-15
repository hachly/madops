// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { newId } from '@mados/shared';
import { ROLE_ACTIONS } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, ok, rest } from './attack-records.ts';
import { key, type Step } from './attack-workflows.ts';

const T = 300_000;
const WAIT = 20_000;
const TAG = newId().slice(-5).toLowerCase();
const SHOTS = fileURLToPath(new URL('../.check/screens/', import.meta.url));

let h: Harness;
let kimId = '';
let kimWas: { builtIn: 'owner' | 'admin' | 'user' } | { roleId: string } = { builtIn: 'user' };
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate() });
  mkdirSync(SHOTS, { recursive: true });
  kimId = h.world.user('Kim').id;
  const was = await h.roles.roleOf(await h.tenant(OWNER, null), kimId);
  if (was?.id) kimWas = { roleId: was.id };
  else if (was?.builtIn === 'owner' || was?.builtIn === 'admin' || was?.builtIn === 'user') kimWas = { builtIn: was.builtIn };
}, 10 * 60_000);
afterAll(async () => {
  if (h && kimId) await h.roles.assign(await h.tenant(OWNER, null), kimId, kimWas).catch(() => undefined);
  await h?.close();
});

const owner = () => rest(h, OWNER);
const kim = () => rest(h, 'Kim');
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

const rights = (makesTags: boolean) => ({ contacts: makesTags ? [...ROLE_ACTIONS] : ROLE_ACTIONS.filter((a) => a !== 'manage-settings'), notes: [...ROLE_ACTIONS], workflows: [...ROLE_ACTIONS] });

async function kimOn(makesTags: boolean): Promise<string> {
  const at = await h.tenant(OWNER, null);
  const made = await h.roles.create(at, { name: `Front desk ${key('r')}`, rights: rights(makesTags) });
  if (made.id === null) throw new Error('the Role has no id');
  await h.roles.assign(at, kimId, { roleId: made.id });
  return made.id;
}

async function libraryTag(): Promise<string> {
  const name = `recall due ${key('t')}`.toLowerCase();
  return ok<{ name: string }>(await owner().call('tags.create', { name }), `adding the tag ${name}`).name;
}

interface Drafted {
  id: string;
  stepId: string;
  triggerId: string;
}

async function drafted(tag: string): Promise<Drafted> {
  const step: Step = { id: key('tag'), kind: 'tags', action: 'add', tags: [tag], next: null };
  const triggerId = key('t');
  const from = { format: 1, triggers: [{ id: triggerId, kind: 'tag.added', options: { tag }, filter: null, start: step.id }], steps: [step], settings: {} };
  const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `Hygiene recall ${TAG}-${key('w')}`, type: 'marketing', from }), 'drafting the workflow');
  return { id: made.id, stepId: step.id, triggerId };
}

async function saved(d: Drafted): Promise<{ stepTags: unknown; triggerTag: unknown }> {
  const w = ok<{ draft: { steps: { id: string; tags?: unknown }[]; triggers: { id: string; options?: { tag?: unknown } }[] } }>(await owner().call('workflows.get', { id: d.id }), 'reading the draft');
  return { stepTags: w.draft.steps.find((s) => s.id === d.stepId)?.tags ?? null, triggerTag: w.draft.triggers.find((t) => t.id === d.triggerId)?.options?.tag ?? null };
}

async function inLibrary(name: string): Promise<boolean> {
  const list = ok<{ tags: { name: string }[] }>(await owner().call('tags.list', {}), 'listing the tags');
  return list.tags.some((t) => t.name.toLowerCase() === name.toLowerCase());
}

async function opened(d: Drafted, at: 'step' | 'trigger', theme: 'light' | 'dark' = 'light'): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: 'Kim', subAccount: 'Acme' });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${theme}' }))` });
  await page.goto(browser.path('Acme', `automation/workflows/${d.id}${at === 'step' ? `?step=${d.stepId}` : ''}`));
  if (at === 'trigger') await page.getByTestId(`trigger-${d.triggerId}`).click({ timeout: WAIT });
  await page.locator('[data-slot="combobox-trigger"]').first().waitFor({ state: 'visible', timeout: WAIT });
  await page.waitForLoadState('networkidle');
  return page;
}

const pickerOf = (page: BrowserPage, at: 'step' | 'trigger', holds: string) =>
  at === 'step' ? page.getByTestId('tags-picker').locator('[data-slot="combobox-trigger"]').first() : page.getByRole('combobox', { name: `Tag: ${holds}`, exact: true });

async function typed(page: BrowserPage, at: 'step' | 'trigger', holds: string, name: string): Promise<void> {
  await pickerOf(page, at, holds).click({ timeout: WAIT });
  await page.getByRole('combobox', { name: 'Find or type a tag' }).fill(name);
  await page.waitForLoadState('networkidle');
  await pause(600);
}

const addOption = (page: BrowserPage, name: string) => page.getByRole('option', { name: `Add "${name}"`, exact: true });

async function offer(page: BrowserPage, name: string): Promise<{ add: boolean; empty: string | null }> {
  const add = await addOption(page, name).isVisible();
  const empty = await page.getByRole('listbox').locator('li:not([role="option"])').first().innerText({ timeout: 2_000 }).catch(() => null);
  return { add, empty };
}

type El = { parentElement: El | null };
type Ctx = { fillStyle: string; clearRect(x: number, y: number, w: number, h: number): void; fillRect(x: number, y: number, w: number, h: number): void; drawImage(i: unknown, x: number, y: number): void; getImageData(x: number, y: number, w: number, h: number): { data: ArrayLike<number> } };
type Win = {
  document: { documentElement: { classList: { contains(name: string): boolean } }; createElement(tag: 'canvas'): { width: number; height: number; getContext(kind: '2d'): Ctx } };
  getComputedStyle(el: El): { color: string; backgroundColor: string };
  Image: new () => { src: string; width: number; height: number; decode(): Promise<void> };
};
const isDark = (page: BrowserPage) => page.evaluate(() => (globalThis as unknown as Win).document.documentElement.classList.contains('dark'));
type Rgb = [number, number, number];

function luminance([r, g, b]: Rgb): number {
  const lin = (v: number) => {
    const c = v / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}
const ratio = (a: Rgb, b: Rgb) => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return Math.round(((hi + 0.05) / (lo + 0.05)) * 100) / 100;
};

async function contrastOf(page: BrowserPage, line: ReturnType<BrowserPage['getByTestId']>): Promise<{ declared: { text: Rgb; background: Rgb; ratio: number }; drawn: { text: Rgb; background: Rgb; ratio: number } }> {
  const declared = await line.evaluate((node) => {
    const win = globalThis as unknown as Win;
    const canvas = win.document.createElement('canvas');
    canvas.width = 1;
    canvas.height = 1;
    const c = canvas.getContext('2d');
    const rgba = (colour: string): number[] => {
      c.clearRect(0, 0, 1, 1);
      c.fillStyle = colour;
      c.fillRect(0, 0, 1, 1);
      return Array.from(c.getImageData(0, 0, 1, 1).data);
    };
    const layers: string[] = [];
    let at: El | null = node as unknown as El;
    while (at !== null) {
      const background = win.getComputedStyle(at).backgroundColor;
      layers.push(background);
      if ((rgba(background)[3] ?? 0) === 255) break;
      at = at.parentElement;
    }
    c.clearRect(0, 0, 1, 1);
    c.fillStyle = '#ffffff';
    c.fillRect(0, 0, 1, 1);
    for (const layer of layers.reverse()) {
      c.fillStyle = layer;
      c.fillRect(0, 0, 1, 1);
    }
    const background = Array.from(c.getImageData(0, 0, 1, 1).data).slice(0, 3);
    c.fillStyle = win.getComputedStyle(node as unknown as El).color;
    c.fillRect(0, 0, 1, 1);
    return { text: Array.from(c.getImageData(0, 0, 1, 1).data).slice(0, 3), background };
  });
  const png = (await line.screenshot()).toString('base64');
  const pixels = await page.evaluate(async (data) => {
    const win = globalThis as unknown as Win;
    const image = new win.Image();
    image.src = `data:image/png;base64,${data}`;
    await image.decode();
    const canvas = win.document.createElement('canvas');
    canvas.width = image.width;
    canvas.height = image.height;
    const c = canvas.getContext('2d');
    c.drawImage(image, 0, 0);
    return Array.from(c.getImageData(0, 0, image.width, image.height).data);
  }, png);
  const counts = new Map<string, number>();
  const seen: Rgb[] = [];
  for (let i = 0; i + 3 < pixels.length; i += 4) {
    const px: Rgb = [pixels[i] ?? 0, pixels[i + 1] ?? 0, pixels[i + 2] ?? 0];
    seen.push(px);
    counts.set(px.join(','), (counts.get(px.join(',')) ?? 0) + 1);
  }
  const common = [...counts].sort((a, b) => b[1] - a[1])[0]?.[0] ?? '0,0,0';
  const background = common.split(',').map(Number) as Rgb;
  const text = seen.reduce((best, px) => (Math.abs(luminance(px) - luminance(background)) > Math.abs(luminance(best) - luminance(background)) ? px : best), background);
  const asRgb = (v: number[]) => [v[0] ?? 0, v[1] ?? 0, v[2] ?? 0] as Rgb;
  return {
    declared: { text: asRgb(declared.text), background: asRgb(declared.background), ratio: ratio(asRgb(declared.text), asRgb(declared.background)) },
    drawn: { text, background, ratio: ratio(text, background) },
  };
}

async function refusalShown(page: BrowserPage, shot: string): Promise<{ text: string | null; role: string | null; dark: boolean; reads: { declared: boolean; drawn: boolean; themed: boolean }; figures: string }> {
  const line = page.getByTestId('tag-picker-refusal');
  const shown = await line.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
  await page.screenshot({ path: `${SHOTS}${shot}.png` });
  const dark = await isDark(page);
  if (!shown) return { text: null, role: null, dark, reads: { declared: false, drawn: false, themed: false }, figures: 'no refusal line' };
  const c = await contrastOf(page, line);
  const back = luminance(c.drawn.background);
  return {
    text: await line.innerText(),
    role: await line.getAttribute('role'),
    dark,
    reads: { declared: c.declared.ratio >= 4.5, drawn: c.drawn.ratio >= 4.5, themed: dark ? back < 0.2 : back > 0.6 },
    figures: JSON.stringify(c),
  };
}

async function closing(page: BrowserPage | undefined): Promise<void> {
  await page?.context().close().catch(() => undefined);
}

async function serverSays(name: string): Promise<{ code: string; message: string }> {
  const out = await kim().call('tags.create', { name });
  return out.ok ? { code: 'made', message: '' } : { code: out.error.code, message: out.error.message };
}

describe('"Add <name>" on a tag step, by what the session may do', () => {
  it('Kim on a Role that may make tags is offered "Add <name>" for a name no tag has; on one that may not, she is not, and the list says no tag has that name', async () => {
    const start = await libraryTag();
    const d = await drafted(start);
    const name = `whitening interest ${TAG}`;
    let page: BrowserPage | undefined;
    const seen: Record<string, unknown> = {};
    try {
      await kimOn(true);
      page = await opened(d, 'step');
      await typed(page, 'step', start, name);
      seen['may'] = await offer(page, name);
      await closing(page);
      await kimOn(false);
      page = await opened(d, 'step');
      await typed(page, 'step', start, name);
      seen['mayNot'] = await offer(page, name);
    } finally {
      await closing(page);
    }
    expect(seen).toEqual({ may: { add: true, empty: null }, mayNot: { add: false, empty: 'No tag has that name' } });
  }, T);

  it("session.get's answer about tags.create failing: Kim, who may make tags, is still offered \"Add <name>\", and choosing it makes the tag and puts it on the step", async () => {
    const start = await libraryTag();
    const d = await drafted(start);
    const name = `sensitivity ${TAG}`;
    let page: BrowserPage | undefined;
    let failed = 0;
    try {
      await kimOn(true);
      const browser = await h.browser();
      page = await browser.page({ as: 'Kim', subAccount: 'Acme' });
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.route(
        (url) => url.pathname.endsWith('/api/session/get') && decodeURIComponent(url.search).includes('tags.create'),
        async (route) => {
          failed++;
          await route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ error: { code: 'internal', message: 'Something went wrong on our side.' } }) });
        },
      );
      await page.goto(browser.path('Acme', `automation/workflows/${d.id}?step=${d.stepId}`));
      await page.getByTestId('tags-picker').waitFor({ state: 'visible', timeout: WAIT });
      await page.waitForLoadState('networkidle');
      await typed(page, 'step', start, name);
      const offered = await offer(page, name);
      if (offered.add) await addOption(page, name).click({ timeout: WAIT });
      let kept: unknown = null;
      for (let i = 0; i < 40; i++) {
        kept = (await saved(d)).stepTags;
        if (Array.isArray(kept) && kept.includes(name)) break;
        await pause(250);
      }
      expect({ asked: failed > 0, offered, made: await inLibrary(name), kept }).toEqual({ asked: true, offered: { add: true, empty: null }, made: true, kept: [start, name] });
    } finally {
      await closing(page);
    }
  }, T);
});

describe("tags.create's refusal under the picker, in the server's words", () => {
  for (const theme of ['light', 'dark'] as const) {
    it(`a name past 100 characters, offered as "Add <name>" at a tag step and chosen: the refusal is said under the picker in the server's words (role=alert), no tag is made and the step keeps its tags (${theme})`, async () => {
      const start = await libraryTag();
      const d = await drafted(start);
      const name = `hygiene recall reminder ${TAG} ${'for the six monthly cleaning and polish '.repeat(3)}`.trim();
      let page: BrowserPage | undefined;
      try {
        await kimOn(true);
        const said = await serverSays(name);
        page = await opened(d, 'step', theme);
        await typed(page, 'step', start, name);
        const offered = await offer(page, name);
        if (offered.add) await addOption(page, name).click({ timeout: WAIT });
        const shown = await refusalShown(page, `tag-create-refused-long-${theme}`);
        await pause(800);
        expect({ length: name.length > 100, said: said.code, offered: offered.add, shown: { ...shown, figures: undefined }, made: await inLibrary(name), kept: await saved(d) }, shown.figures).toEqual({
          length: true,
          said: 'invalid_input',
          offered: true,
          shown: { text: said.message, role: 'alert', dark: theme === 'dark', reads: { declared: true, drawn: true, themed: true }, figures: undefined },
          made: false,
          kept: { stepTags: [start], triggerTag: start },
        });
      } finally {
        await closing(page);
      }
    }, T);

    it(`the right to make tags taken from Kim's Role after her page read it: "Add <name>" on a Tag added trigger's tag, chosen, is refused, said under the picker in the server's words, no tag made and the trigger keeping its tag (${theme})`, async () => {
      const start = await libraryTag();
      const d = await drafted(start);
      const name = `night guard ${TAG} ${theme}`;
      let page: BrowserPage | undefined;
      try {
        const role = await kimOn(true);
        page = await opened(d, 'trigger', theme);
        await typed(page, 'trigger', start, name);
        const before = await offer(page, name);
        await h.roles.update(await h.tenant(OWNER, null), role, { rights: rights(false) });
        const said = await serverSays(name);
        const still = await addOption(page, name).isVisible();
        if (still) await addOption(page, name).click({ timeout: WAIT });
        const shown = await refusalShown(page, `tag-create-refused-right-${theme}`);
        await pause(800);
        expect({ before: before.add, said: said.code, still, shown: { ...shown, figures: undefined }, made: await inLibrary(name), kept: await saved(d) }, shown.figures).toEqual({
          before: true,
          said: 'forbidden',
          still: true,
          shown: { text: said.message, role: 'alert', dark: theme === 'dark', reads: { declared: true, drawn: true, themed: true }, figures: undefined },
          made: false,
          kept: { stepTags: [start], triggerTag: start },
        });
      } finally {
        await closing(page);
      }
    }, T);
  }
});

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate() });
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const ADMIN = 'Acme Admin';
type Model = 'first' | 'latest';
const ABOUT: Record<Model, string> = {
  first: 'Where each Contact first came from, and the revenue won from them.',
  latest: 'Where each Contact came from most recently, and the revenue won from them.',
};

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
  const dir = join(logs, newest, 'attribution-about');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function open(theme: 'light' | 'dark', width: number, extra: Record<string, string> = {}): Promise<BrowserPage> {
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
  await page.setViewportSize({ width, height: width < 600 ? 844 : 900 });
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(`${browser.path('Acme', 'reporting')}?${new URLSearchParams({ view: 'attribution', ...extra }).toString()}`);
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  await page.getByTestId('attribution-report').waitFor({ state: 'visible', timeout: 30_000 });
  return page;
}

interface Drawn {
  copies: number;
  box: { width: number; height: number; top: number } | null;
  cutOff: boolean;
  contrast: number | null;
}

async function drawn(page: BrowserPage, model: Model): Promise<Drawn> {
  const matches = page.getByTestId('attribution-report').getByText(ABOUT[model], { exact: true });
  const all = await matches.all();
  let copies = 0;
  for (const m of all) if (await m.isVisible()) copies++;
  if (copies === 0) return { copies, box: null, cutOff: false, contrast: null };
  const first = matches.first();
  const box = await first.boundingBox();
  const read = await first.evaluate((node) => {
    interface Canvas2d {
      fillStyle: string;
      clearRect(x: number, y: number, w: number, h: number): void;
      fillRect(x: number, y: number, w: number, h: number): void;
      getImageData(x: number, y: number, w: number, h: number): { data: ArrayLike<number> };
    }
    interface El {
      scrollWidth: number;
      clientWidth: number;
      parentElement: El | null;
    }
    const el = node as unknown as El;
    const doc = (globalThis as unknown as { document: { createElement(tag: 'canvas'): { getContext(kind: '2d'): Canvas2d | null } } }).document;
    const view = globalThis as unknown as { getComputedStyle(el: El): { color: string; backgroundColor: string } };
    const ctx = doc.createElement('canvas').getContext('2d');
    if (!ctx) return { cutOff: el.scrollWidth > el.clientWidth + 1, contrast: -1 };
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
    return { cutOff: el.scrollWidth > el.clientWidth + 1, contrast: (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05) };
  });
  return { copies, box: box ? { width: box.width, height: box.height, top: box.y } : null, cutOff: read.cutOff, contrast: read.contrast };
}

async function settled(page: BrowserPage, model: Model): Promise<Drawn> {
  let last = await drawn(page, model);
  for (let i = 0; i < 40 && last.copies === 0; i++) {
    await page.waitForTimeout(250);
    last = await drawn(page, model);
  }
  return last;
}

function judge(shown: Drawn, other: Drawn, figuresTop: number) {
  return {
    copies: shown.copies,
    otherCopies: other.copies,
    drawnBig: shown.box !== null && shown.box.width > 40 && shown.box.height >= 10,
    aboveTheFigures: shown.box !== null && shown.box.top < figuresTop,
    cutOff: shown.cutOff,
    reads: shown.contrast !== null && shown.contrast >= 4.5,
  };
}

const WANT = { copies: 1, otherCopies: 0, drawnBig: true, aboveTheFigures: true, cutOff: false, reads: true };

async function figuresTop(page: BrowserPage): Promise<number> {
  const figures = page.getByTestId('attribution-report-figures');
  await figures.waitFor({ state: 'visible', timeout: 30_000 });
  return (await figures.boundingBox())?.y ?? Number.NaN;
}

async function chooseModel(page: BrowserPage, model: Model): Promise<void> {
  await page.getByTestId('attribution-report-model').click();
  await page.getByRole('option', { name: model === 'first' ? 'First source' : 'Latest source', exact: true }).click();
}

describe("Reporting › Attribution report › what the chosen model counts", () => {
  for (const theme of ['light', 'dark'] as const) {
    for (const [size, width] of [
      ['desktop', 1440],
      ['phone', 390],
    ] as const) {
      it(`by first source it says where each Contact first came from, by latest source where each came from most recently, above the figures and readable (${theme}, ${size})`, async () => {
        const page = await open(theme, width);
        try {
          expect((await page.getByTestId('attribution-report-model').innerText()).trim(), 'guard: the switch starts on the first source').toBe('First source');
          const top = await figuresTop(page);
          const first = await settled(page, 'first');
          await page.screenshot({ path: join(shotDir(), `first-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
          expect({ said: first.copies > 0 ? ABOUT.first : null, ...judge(first, await drawn(page, 'latest'), top) }, `by first source (contrast ${first.contrast?.toFixed(2) ?? 'none'})`).toEqual({ said: ABOUT.first, ...WANT });

          await chooseModel(page, 'latest');
          await page.waitForURL(/model=latest/, { timeout: 10_000 });
          const latest = await settled(page, 'latest');
          await page.screenshot({ path: join(shotDir(), `latest-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
          expect({ said: latest.copies > 0 ? ABOUT.latest : null, ...judge(latest, await drawn(page, 'first'), await figuresTop(page)) }, 'by latest source').toEqual({ said: ABOUT.latest, ...WANT });

          await chooseModel(page, 'first');
          const again = await settled(page, 'first');
          expect({ url: /model=/.test(page.url()), ...judge(again, await drawn(page, 'latest'), await figuresTop(page)) }, 'by first source again').toEqual({ url: false, ...WANT });
        } finally {
          await page.context().close().catch(() => undefined);
        }
      }, 180_000);
    }

    it(`an address naming the latest model opens on its sentence alone (${theme})`, async () => {
      const page = await open(theme, 1440, { model: 'latest' });
      try {
        expect((await page.getByTestId('attribution-report-model').innerText()).trim(), 'guard: the switch says Latest source').toBe('Latest source');
        const latest = await settled(page, 'latest');
        expect({ said: latest.copies > 0 ? ABOUT.latest : null, ...judge(latest, await drawn(page, 'first'), await figuresTop(page)) }).toEqual({ said: ABOUT.latest, ...WANT });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    }, 120_000);
  }
});

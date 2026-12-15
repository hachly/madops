// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import AxeBuilder from '@axe-core/playwright';
import type { Locator, Page } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import { linksOf } from './attack-email-canvas.ts';
import { SAM, bootMarketing, ok, rest, word } from './attack-email-marketing.ts';

type Block = { type: string; props?: Record<string, unknown>; children?: Block[] };
interface Saved {
  version: number;
  document: Block[];
  detachedBlockIds: string[];
}

const LONG = 5 * 60_000;
const WAIT = 30_000;
let h: Harness;
const acme = () => rest(h, SAM);

beforeAll(async () => {
  h = await bootMarketing();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const words = (text: string): Block => ({ type: 'text', props: { text } });
const HEADING: Block = { type: 'heading', props: { text: 'Harvest supper at the Old Mill', level: 1 } };
const FIRST: Block = words('Five courses from the kitchen garden.');
const SECOND: Block = words('Cider from the orchard behind the mill.');
const BUTTON: Block = { type: 'button', props: { text: 'Book a table', href: 'https://oldmill.example/book' } };

async function template(name: string, document: Block[]): Promise<string> {
  return ok<{ id: string }>(await acme().call('email-templates.create', { name: `${name} ${word()}`, subject: 'Harvest supper at the Old Mill', document }), `the template ${name}`).id;
}
const saved = async (id: string): Promise<Saved> => ok<Saved>(await acme().call('email-templates.get', { id }), 'reading the template');

async function poll<T>(read: () => Promise<T>, done: (value: T) => boolean, ms = WAIT): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const value = await read();
    if (done(value) || Date.now() > end) return value;
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

const pages: Page[] = [];
afterAll(async () => {
  for (const page of pages) await page.context().close().catch(() => undefined);
});

async function editor(id: string, page?: Page): Promise<Page> {
  let open = page;
  if (!open) {
    const browser = await h.browser();
    open = await browser.page({ as: SAM, subAccount: 'Acme' });
    pages.push(open);
    await open.setViewportSize({ width: 1440, height: 960 });
    await open.goto(browser.path('Acme', `email-templates/${id}`));
  }
  await open.getByTestId('template-editor').waitFor({ state: 'visible', timeout: WAIT });
  await open.getByTestId('tile-heading').waitFor({ state: 'visible', timeout: WAIT });
  return open;
}

async function save(page: Page, id: string, before: number): Promise<Saved> {
  await page.getByTestId('template-save').click({ timeout: WAIT });
  return poll(() => saved(id), (t) => t.version > before);
}

const CANVAS = `[...document.querySelectorAll('[data-testid="email-canvas"] [data-block]')].map((e) => {
  const type = e.dataset.type || '';
  const leaf = e.querySelector('.ec-text, .ec-heading, .ec-button, .ec-footer');
  const text = ['text', 'heading', 'button', 'footer'].includes(type) && leaf ? (leaf.textContent || '').trim() : '';
  return (e.dataset.block || '') + ':' + type + ':' + text;
})`;
const canvas = (page: Page): Promise<string[]> => page.evaluate<string[]>(CANVAS);

function lines(blocks: Block[], parent: number[] = []): string[] {
  return blocks.flatMap((b, i) => {
    const path = [...parent, i];
    const text = ['text', 'heading', 'button', 'footer'].includes(b.type) && typeof b.props?.['text'] === 'string' ? b.props['text'] : '';
    return [`${path.join('-')}:${b.type}:${String(text).trim()}`, ...lines(b.children ?? [], path)];
  });
}

async function drag(page: Page, from: Locator, to: Locator, where: 'top' | 'middle' = 'top'): Promise<boolean> {
  const a = await from.boundingBox();
  const b = await to.boundingBox();
  if (!a || !b) return false;
  await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
  await page.mouse.down();
  const y = where === 'top' ? b.y + Math.min(6, b.height / 4) : b.y + b.height / 2;
  await page.mouse.move(b.x + b.width / 2, y, { steps: 12 });
  const line = await page.getByTestId('drop-line').waitFor({ state: 'attached', timeout: 5_000 }).then(() => true, () => false);
  await page.mouse.move(b.x + b.width / 2 + 2, y, { steps: 3 });
  await page.mouse.up();
  return line;
}

describe('dragging, moving, copying and removing, with undo and redo', () => {
  it('regression: a tile held over the email shows the drop line, and let go between two blocks it lands there', async () => {
    const id = await template('Drop between', [HEADING, FIRST, BUTTON]);
    const page = await editor(id);
    const line = await drag(page, page.getByTestId('tile-divider'), page.getByTestId('block-1'));
    await page.getByTestId('block-3').waitFor({ state: 'attached', timeout: 10_000 }).catch(() => undefined);
    const shown = await canvas(page);
    const kept = await save(page, id, 1);
    expect({ line, types: shown.map((l) => l.split(':')[1]), saved: lines(kept.document) }).toEqual({ line: true, types: ['heading', 'divider', 'text', 'button'], saved: shown });
  }, LONG);

  it("regression: a tile dropped on a row's empty column lands in that column, and is saved there", async () => {
    const row: Block = { type: 'section', props: {}, children: [{ type: 'columns', props: {}, children: [{ type: 'column', props: {}, children: [FIRST] }, { type: 'column', props: {}, children: [] }] }] };
    const id = await template('Drop in a column', [HEADING, row]);
    const page = await editor(id);
    const line = await drag(page, page.getByTestId('tile-button'), page.getByTestId('drop-empty-1-0-1'), 'middle');
    await page.getByTestId('block-1-0-1-0').waitFor({ state: 'attached', timeout: 10_000 }).catch(() => undefined);
    const shown = await canvas(page);
    const kept = await save(page, id, 1);
    expect({ line, landed: shown.find((l) => l.startsWith('1-0-1-0:'))?.split(':')[1], saved: lines(kept.document) }).toEqual({ line: true, landed: 'button', saved: shown });
  }, LONG);

  it('regression: added by drag, moved by its handle and by Alt+arrow, copied with Ctrl+D and removed with Delete; undo takes every change back to the start, redo brings each again, and Save keeps what the canvas shows', async () => {
    const start = [HEADING, FIRST, SECOND, BUTTON];
    const id = await template('Undo everything', start);
    const page = await editor(id);
    const steps: string[][] = [await canvas(page)];
    await drag(page, page.getByTestId('tile-divider'), page.getByTestId('block-1'));
    await page.getByTestId('block-4').waitFor({ state: 'attached', timeout: 10_000 });
    steps.push(await canvas(page));
    await page.getByTestId('block-4').click();
    await drag(page, page.getByTestId('block-drag'), page.getByTestId('block-0'));
    await poll(() => canvas(page), (c) => c[0]?.includes(':button:') ?? false, 10_000);
    steps.push(await canvas(page));
    await page.getByTestId('block-3').click();
    await page.keyboard.press('Alt+ArrowDown');
    await poll(() => canvas(page), (c) => c[4]?.endsWith(FIRST.props?.['text'] as string) ?? false, 10_000);
    steps.push(await canvas(page));
    await page.keyboard.press('Control+d');
    await page.getByTestId('block-5').waitFor({ state: 'attached', timeout: 10_000 });
    steps.push(await canvas(page));
    await page.keyboard.press('Delete');
    await page.getByTestId('block-5').waitFor({ state: 'detached', timeout: 10_000 });
    steps.push(await canvas(page));
    const back: string[][] = [];
    for (let i = 0; i < 5; i++) {
      await page.getByTestId('editor-undo').click({ timeout: 10_000 });
      back.push(await canvas(page));
    }
    const undoLeft = await page.getByTestId('editor-undo').isEnabled();
    const forward: string[][] = [];
    for (let i = 0; i < 5; i++) {
      await page.getByTestId('editor-redo').click({ timeout: 10_000 });
      forward.push(await canvas(page));
    }
    const kept = await save(page, id, 1);
    expect({
      start: steps[0],
      types: steps.map((s) => s.map((l) => l.split(':')[1]).join(' ')),
      back,
      undoLeft,
      forward,
      saved: lines(kept.document),
    }).toEqual({
      start: lines(start),
      types: ['heading text text button', 'heading divider text text button', 'button heading divider text text', 'button heading divider text text', 'button heading divider text text text', 'button heading divider text text'],
      back: [steps[4], steps[3], steps[2], steps[1], steps[0]],
      undoLeft: false,
      forward: [steps[1], steps[2], steps[3], steps[4], steps[5]],
      saved: steps[5],
    });
  }, LONG);
});

describe('saving', () => {
  it('regression: Save, then Ctrl+S pressed twice at once, makes exactly one version', async () => {
    const id = await template('One version', [HEADING, FIRST]);
    const page = await editor(id);
    await page.getByTestId('block-0').click();
    await page.getByTestId('field-text').fill('Harvest supper, by candlelight');
    await page.getByTestId('template-save').click();
    await page.keyboard.press('Control+s');
    await page.keyboard.press('Control+s');
    await poll(() => page.getByTestId('save-state').getAttribute('data-state'), (s) => s === 'saved');
    await page.waitForTimeout(3_000);
    const kept = await saved(id);
    expect({ version: kept.version, heading: kept.document[0]?.props?.['text'] }).toEqual({ version: 2, heading: 'Harvest supper, by candlelight' });
  }, LONG);

  const writing = { typed: false };
  it('regression: Ctrl+S while writing in a block in place does not save', async () => {
    const id = await template('Save while writing', [HEADING, FIRST]);
    const page = await editor(id);
    await page.getByTestId('block-1').click();
    await page.getByTestId('block-1').click();
    await page.getByTestId('canvas-writing').waitFor({ state: 'visible', timeout: 10_000 });
    await page.keyboard.type(' Bring a friend.');
    writing.typed = ((await page.getByTestId('canvas-writing').textContent()) ?? '').endsWith('Bring a friend.');
    await page.keyboard.press('Control+s');
    const kept = await poll(() => saved(id), (t) => t.version > 1, 10_000);
    expect({ version: kept.version, words: kept.document[1]?.props?.['text'] }).toEqual({ version: 2, words: 'Five courses from the kitchen garden. Bring a friend.' });
  }, LONG);
  it('regression: the pin above stands on its scene: the words typed in place showed on the canvas before Ctrl+S', () => {
    expect(writing.typed).toBe(true);
  });
});

describe('changes kept on this device', () => {
  const keyOf = (page: Page, id: string) => `madops.email-builder.${new URL(page.url()).pathname.split('/')[2] ?? ''}.${id}`;
  const keptNow = (page: Page, key: string) => page.evaluate<string | null>(`window.localStorage.getItem(${JSON.stringify(key)})`);

  it('regression: changes not saved are kept and offered back on reopening, with no version made; restoring brings them back, discarding shows the saved version, and saving leaves nothing to offer', async () => {
    const id = await template('Kept changes', [HEADING, FIRST]);
    const page = await editor(id);
    const key = keyOf(page, id);
    await page.getByTestId('block-0').click();
    await page.getByTestId('field-text').fill('Autumn supper at the Old Mill');
    const keptAfterEdit = (await poll(() => keptNow(page, key), (v) => v !== null && v.includes('Autumn supper'), 10_000)) !== null;
    await page.reload();
    await editor(id, page);
    const offered = await page.getByTestId('kept-offer').isVisible({ timeout: 10_000 }).catch(() => false);
    const headingBefore = (await canvas(page))[0];
    await page.getByTestId('kept-restore').click();
    const restored = (await canvas(page))[0];
    const stateAfterRestore = await page.getByTestId('save-state').getAttribute('data-state');
    await page.reload();
    await editor(id, page);
    await page.getByTestId('kept-offer').waitFor({ state: 'visible', timeout: 10_000 });
    await page.getByTestId('kept-discard').click();
    const discarded = (await canvas(page))[0];
    const keptAfterDiscard = await keptNow(page, key);
    await page.reload();
    await editor(id, page);
    await page.waitForTimeout(2_000);
    const offeredAfterDiscard = await page.getByTestId('kept-offer').isVisible();
    const versionUnsaved = (await saved(id)).version;
    await page.getByTestId('block-0').click();
    await page.getByTestId('field-text').fill('Autumn supper, saved');
    await save(page, id, 1);
    await page.reload();
    await editor(id, page);
    await page.waitForTimeout(2_000);
    expect({
      keptAfterEdit,
      offered,
      headingBefore,
      restored,
      stateAfterRestore,
      discarded,
      keptAfterDiscard,
      offeredAfterDiscard,
      versionUnsaved,
      offeredAfterSave: await page.getByTestId('kept-offer').isVisible(),
      keptAfterSave: await keptNow(page, key),
    }).toEqual({
      keptAfterEdit: true,
      offered: true,
      headingBefore: '0:heading:Harvest supper at the Old Mill',
      restored: '0:heading:Autumn supper at the Old Mill',
      stateAfterRestore: 'unsaved',
      discarded: '0:heading:Harvest supper at the Old Mill',
      keptAfterDiscard: null,
      offeredAfterDiscard: false,
      versionUnsaved: 1,
      offeredAfterSave: false,
      keptAfterSave: null,
    });
  }, LONG);

  const offered = { changed: false };
  it('regression: changes made while the offer of earlier kept changes is left unanswered are not kept', async () => {
    const id = await template('Kept while offered', [HEADING, FIRST]);
    const page = await editor(id);
    const key = keyOf(page, id);
    await page.getByTestId('block-0').click();
    await page.getByTestId('field-text').fill('Autumn supper at the Old Mill');
    await poll(() => keptNow(page, key), (v) => v !== null && v.includes('Autumn supper'), 10_000);
    await page.reload();
    await editor(id, page);
    await page.getByTestId('kept-offer').waitFor({ state: 'visible', timeout: 10_000 });
    await page.getByTestId('block-1').click();
    await page.getByTestId('field-text').fill('Six courses from the kitchen garden.');
    await page.waitForTimeout(2_000);
    offered.changed = (await canvas(page))[1] === '1:text:Six courses from the kitchen garden.';
    const kept = await keptNow(page, key);
    expect(kept ?? '').toContain('Six courses from the kitchen garden.');
  }, LONG);
  it('regression: the pin above stands on its scene: the change made while the offer showed was on the canvas', () => {
    expect(offered.changed).toBe(true);
  });
});

describe("the words' bar", () => {
  it('regression: the writing bar fits above the email and stays visible beside a scrolled block', async () => {
    const id = await template('Writing bar placement', Array.from({ length: 45 }, (_, i) => words(`Paragraph ${i + 1} of the local draft.`)));
    const page = await editor(id);
    const toolbar = page.getByTestId('text-tools');
    const geometry = (path: number) => page.evaluate<{
      inViewport: boolean; inCanvasWidth: boolean; aboveBlock: boolean; usable: boolean; top: number; scroll: number;
    }>(`(() => {
      const canvas = document.querySelector('[data-testid="email-canvas"]');
      const panel = canvas.closest('main');
      const bar = document.querySelector('[data-testid="text-tools"]');
      const action = bar.querySelector('[data-testid="text-done"]').getBoundingClientRect();
      const rect = bar.getBoundingClientRect(), area = panel.getBoundingClientRect(), email = canvas.getBoundingClientRect();
      const block = document.querySelector('[data-testid="block-${path}"]').getBoundingClientRect();
      const hit = document.elementFromPoint(action.x + action.width / 2, action.y + action.height / 2);
      return { inViewport: rect.top >= area.top && rect.bottom <= area.bottom, inCanvasWidth: rect.left >= email.left - 1 && rect.right <= email.right + 1,
        aboveBlock: rect.bottom <= block.top + 1, usable: !!hit?.closest('[data-testid="text-done"]'), top: rect.top, scroll: panel.scrollTop };
    })()`);
    const open = async (path: number) => {
      const block = page.getByTestId(`block-${path}`);
      await block.click();
      await block.click();
      await toolbar.waitFor({ state: 'visible' });
    };
    await open(0);
    const first = await geometry(0);
    expect(first).toMatchObject({ inViewport: true, inCanvasWidth: true, aboveBlock: true, usable: true });
    await page.getByTestId('text-done').click();
    await open(32);
    const lower = await geometry(31);
    expect(lower.scroll).toBeGreaterThan(0);
    expect(lower).toMatchObject({ inViewport: true, inCanvasWidth: true, aboveBlock: true, usable: true });
    expect(Math.abs(lower.top - first.top)).toBeLessThanOrEqual(1);
    await page.getByTestId('text-done').click();
    expect(await page.getByTestId('canvas-writing').count()).toBe(0);
  }, LONG);

  it('regression: at 820 pixels the block panel X keeps the selected block and its settings can reopen', async () => {
    const id = await template('Tablet block selection', [HEADING, FIRST, SECOND]);
    const browser = await h.browser();
    const page = await browser.page({ as: SAM, subAccount: 'Acme', phone: { width: 820, height: 820 } });
    pages.push(page);
    await page.goto(browser.path('Acme', `email-templates/${id}`));
    await page.getByTestId('template-editor').waitFor({ state: 'visible', timeout: WAIT });
    const chosen = page.getByTestId('block-1');
    const panel = page.getByTestId('block-panel');
    const toggle = page.getByTestId('block-panel-toggle');
    await chosen.tap();
    await panel.waitFor({ state: 'visible' });
    expect(await chosen.getAttribute('aria-current')).toBe('true');
    await panel.getByRole('button', { name: 'Close', exact: true }).tap();
    await panel.waitFor({ state: 'hidden' });
    expect(await chosen.getAttribute('aria-current')).toBe('true');
    expect(await toggle.getAttribute('aria-expanded')).toBe('false');
    await toggle.tap();
    await panel.waitFor({ state: 'visible' });
    expect(await chosen.getAttribute('aria-current')).toBe('true');
    expect(await toggle.getAttribute('aria-expanded')).toBe('true');
    await panel.getByRole('button', { name: 'Close', exact: true }).tap();
    await chosen.tap();
    await page.getByTestId('canvas-writing').waitFor({ state: 'visible' });
    expect(await panel.isVisible()).toBe(false);
    expect(await page.getByTestId('canvas-writing').innerText()).toContain('Five courses from the kitchen garden.');
  }, LONG);

  it('regression: a word chosen and made bold goes out bold; a link added to javascript: never goes out, and nothing runs', async () => {
    const id = await template('Bold and a link', [HEADING, words('Harvest supper')]);
    const page = await editor(id);
    let dialogs = 0;
    page.on('dialog', (d) => {
      dialogs += 1;
      void d.dismiss();
    });
    await page.getByTestId('block-1').click();
    await page.getByTestId('block-1').click();
    await page.getByTestId('canvas-writing').waitFor({ state: 'visible', timeout: 10_000 });
    for (let i = 0; i < 'supper'.length; i++) await page.keyboard.press('Shift+ArrowLeft');
    await page.getByTestId('text-bold').click();
    await poll(() => canvas(page), (c) => c[1]?.includes('**supper**') ?? false, 10_000);
    await page.keyboard.press('End');
    await page.keyboard.type(' menu');
    for (let i = 0; i < 'menu'.length; i++) await page.keyboard.press('Shift+ArrowLeft');
    await page.getByTestId('text-link').click();
    await page.getByTestId('text-link-address').fill('javascript:alert(document.domain)');
    await page.getByTestId('text-link-add').click();
    await page.getByTestId('text-done').click();
    const strong = await page.locator('[data-testid="block-1"] strong').textContent({ timeout: 10_000 }).catch(() => null);
    const anchors = await page.locator('[data-testid="email-canvas"] a').count();
    const kept = await save(page, id, 1);
    const out = ok<{ html: string }>(await acme().call('email-templates.render', { id }), 'rendering');
    expect({
      written: kept.document[1]?.props,
      strong,
      anchors,
      bold: out.html.includes('<strong>supper</strong>'),
      links: linksOf(out.html),
      dialogs,
    }).toEqual({
      written: { text: 'Harvest **supper** [menu](javascript:alert(document.domain))', marks: true },
      strong: 'supper',
      anchors: 0,
      bold: true,
      links: [],
      dialogs: 0,
    });
  }, LONG);
});

describe('reusable blocks on the screen', () => {
  it('regression: a block saved as reusable is placed in its stead; changed everywhere from one template, every template placing it renders the change; detached in another, that one keeps its own copy', async () => {
    const id = await template('Supper with a signature', [HEADING, words('Warmly, the Old Mill kitchen.')]);
    const page = await editor(id);
    await page.getByTestId('block-1').click();
    await page.getByTestId('block-save').click();
    const name = `Mill signature ${word()}`;
    await page.getByTestId('save-block-name').fill(name);
    await page.getByTestId('save-block-submit').click();
    await poll(() => canvas(page), (c) => c[1]?.startsWith('1:block:') ?? false, 10_000);
    const first = await save(page, id, 1);
    const placed = first.document[1]?.props?.['blockId'];
    const blockId = typeof placed === 'string' ? placed : '';
    const other = await template('Brunch with a signature', [HEADING, { type: 'block', props: { blockId } }]);
    await page.getByTestId('block-1').click();
    await page.getByTestId('placement-edit').click();
    await page.getByTestId('block-editing').waitFor({ state: 'visible', timeout: 10_000 });
    await page.getByTestId('block-0').click();
    await page.getByTestId('field-text').fill('With love, the Old Mill kitchen.');
    await page.getByTestId('block-editing-save').click();
    await page.getByTestId('block-editing').waitFor({ state: 'hidden', timeout: WAIT });
    const renderOf = async (t: string) => ok<{ html: string }>(await acme().call('email-templates.render', { id: t }), 'rendering').html;
    const both = await poll(async () => [await renderOf(id), await renderOf(other)], (r) => r.every((x) => x.includes('With love, the Old Mill kitchen.')));
    const page2 = await editor(other);
    await page2.getByTestId('block-1').click();
    await page2.getByTestId('placement-detach').click();
    const detached = await poll(() => saved(other), (t) => t.version > 1);
    ok(await acme().call('email-blocks.update', { id: blockId, document: [words('Yours, the Old Mill kitchen.')] }), 'changing the signature again');
    expect({
      placed: blockId !== '',
      both: both.map((x) => x.includes('With love, the Old Mill kitchen.')),
      detachedIds: detached.detachedBlockIds,
      detachedCopy: lines(detached.document),
      afterFirst: (await renderOf(id)).includes('Yours, the Old Mill kitchen.'),
      afterSecond: (await renderOf(other)).includes('With love, the Old Mill kitchen.'),
    }).toEqual({
      placed: true,
      both: [true, true],
      detachedIds: [blockId],
      detachedCopy: ['0:heading:Harvest supper at the Old Mill', '1:text:With love, the Old Mill kitchen.'],
      afterFirst: true,
      afterSecond: true,
    });
  }, LONG);

  const blockEdit = { changed: false };
  it('regression: while a reusable block is changed everywhere, Undo stays disabled after a change to it', async () => {
    const blockId = ok<{ id: string }>(await acme().call('email-blocks.create', { name: `Mill footer ${word()}`, document: [words('The Old Mill, 4 Weir Lane.')] }), 'a reusable footer').id;
    const id = await template('Supper with a footer', [HEADING, { type: 'block', props: { blockId } }]);
    const page = await editor(id);
    await page.getByTestId('block-1').click();
    await page.getByTestId('placement-edit').click();
    await page.getByTestId('block-editing').waitFor({ state: 'visible', timeout: 10_000 });
    await page.getByTestId('block-0').click();
    await page.getByTestId('field-text').fill('The Old Mill, 4 Weir Lane. Open every day.');
    await page.waitForTimeout(1_500);
    blockEdit.changed = (await canvas(page))[0] === '0:text:The Old Mill, 4 Weir Lane. Open every day.';
    expect(await page.getByTestId('editor-undo').isEnabled()).toBe(true);
  }, LONG);
  it('regression: the pin above stands on its scene: the reusable block was open and its words changed on the canvas', () => {
    expect(blockEdit.changed).toBe(true);
  });
});

describe('the email as Chromium lays it out at 600 and at 375 pixels', () => {
  it('regression: a block kept to desktop shows only at 600, one kept to phones only at 375, set from its bar; a row of two columns sits side by side at 600 and stacks at 375', async () => {
    const id = await template('Screens', [
      HEADING,
      words('Reserve online and save the date.'),
      words('Tap to call the Old Mill.'),
      { type: 'section', props: {}, children: [{ type: 'columns', props: {}, children: [{ type: 'column', props: {}, children: [words('Left column: the menu.')] }, { type: 'column', props: {}, children: [words('Right column: the cellar.')] }] }] },
    ]);
    const page = await editor(id);
    await page.getByTestId('block-1').click();
    await page.getByTestId('block-desktop-only').click();
    await page.getByTestId('block-2').click();
    await page.getByTestId('block-phone-only').click();
    const badges = await page.getByTestId('block-shows').count();
    const kept = await save(page, id, 1);
    const html = ok<{ html: string }>(await acme().call('email-templates.render', { id }), 'rendering').html;
    const browser = await h.browser();
    const view = await browser.page({ as: SAM, subAccount: 'Acme' });
    pages.push(view);
    const at = async (width: number) => {
      await view.setViewportSize({ width, height: 1200 });
      await view.setContent(html);
      const left = await view.getByText('Left column: the menu.').boundingBox();
      const right = await view.getByText('Right column: the cellar.').boundingBox();
      return {
        desktopOnly: await view.getByText('Reserve online and save the date.').isVisible(),
        phoneOnly: await view.getByText('Tap to call the Old Mill.').isVisible(),
        columns: left && right ? (right.y >= left.y + left.height ? 'stacked' : Math.abs(right.y - left.y) < 4 ? 'side by side' : 'other') : 'missing',
      };
    };
    expect({ shows: [kept.document[1]?.props?.['show'], kept.document[2]?.props?.['show']], badges, desktop: await at(600), phone: await at(375) }).toEqual({
      shows: ['desktop', 'phone'],
      badges: 2,
      desktop: { desktopOnly: true, phoneOnly: false, columns: 'side by side' },
      phone: { desktopOnly: false, phoneOnly: true, columns: 'stacked' },
    });
  }, LONG);
});

describe('accessibility', () => {
  it('regression: every control of the builder has a name (axe-core), with nothing chosen, a block chosen and a block being written in', async () => {
    const id = await template('Named controls', [HEADING, FIRST, BUTTON]);
    const page = await editor(id);
    const rules = ['button-name', 'link-name', 'label', 'aria-command-name', 'aria-input-field-name', 'aria-toggle-field-name', 'select-name', 'nested-interactive'];
    const named = async () => {
      const result = await new AxeBuilder({ page }).include('[data-testid="template-editor"]').withRules(rules).analyze();
      return result.violations.flatMap((v) => v.nodes.map((n) => `${v.id}: ${n.target.join(' ')}`));
    };
    const none = await named();
    await page.getByTestId('block-1').click();
    const chosen = await named();
    await page.getByTestId('block-1').click();
    await page.getByTestId('canvas-writing').waitFor({ state: 'visible', timeout: 10_000 });
    const writing = await named();
    expect({ none, chosen, writing }).toEqual({ none: [], chosen: [], writing: [] });
  }, LONG);

  it('regression: the keyboard reaches the tiles and the blocks, adds a block from a tile, chooses a block and reaches its bar, and every stop shows its focus', async () => {
    const id = await template('Keyboard only', [HEADING, FIRST]);
    const page = await editor(id);
    await page.getByTestId('editor-name').focus();
    const stops: { id: string; ring: boolean }[] = [];
    const ring = () =>
      page.evaluate<{ id: string; ring: boolean }>(`(() => {
        const el = document.activeElement;
        if (!el) return { id: '', ring: false };
        const style = getComputedStyle(el);
        const outline = style.outlineStyle !== 'none' && parseFloat(style.outlineWidth) > 0;
        const shadow = style.boxShadow !== 'none' && style.boxShadow !== '';
        const label = el.getAttribute('aria-label');
        return { id: el.getAttribute('data-testid') || el.tagName.toLowerCase() + (label ? '[' + label + ']' : ''), ring: outline || shadow };
      })()`);
    for (let i = 0; i < 80; i++) {
      await page.keyboard.press('Tab');
      const stop = await ring();
      stops.push(stop);
      if (stop.id === 'block-0') break;
    }
    const reached = stops.map((s) => s.id);
    const unringed = stops.filter((s) => !s.ring).map((s) => s.id);
    await page.keyboard.press('Enter');
    const tools: string[] = [];
    for (let i = 0; i < 12; i++) {
      await page.keyboard.press('Tab');
      tools.push((await ring()).id);
    }
    await page.getByTestId('tile-divider').focus();
    await page.keyboard.press('Enter');
    const added = await poll(() => canvas(page), (c) => c.some((l) => l.includes(':divider:')), 10_000);
    expect({
      reached: ['editor-subject', 'send-test', 'view-edit', 'tile-layout-2', 'tile-text', 'block-0'].filter((x) => !reached.includes(x)),
      unringed,
      tools: ['block-down', 'block-duplicate', 'block-remove'].filter((x) => !tools.includes(x)),
      added: added.some((l) => l.includes(':divider:')),
    }).toEqual({ reached: [], unringed: [], tools: [], added: true });
  }, LONG);
});

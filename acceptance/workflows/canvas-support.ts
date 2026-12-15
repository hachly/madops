// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { TRIGGERS, USER, W, call, chain, draft, entries, get, rest, trigger, type Step, type Workflow } from './helpers-build.ts';

export type Locator = ReturnType<BrowserPage['getByTestId']>;
export type Draft = Workflow['draft'];
export interface Point {
  x: number;
  y: number;
}

export const WAIT = 20_000;
export const MOD = 'ControlOrMeta';
export const NAME = 'New lead follow-up';

export const CANVAS_TOOLS = ['workflows.create', 'workflows.get'] as const;

export const S = { sms: 'sms-1', wait: 'wait-1', tag: 'tag-1', ifElse: 'if-else-1', email: 'email-1' } as const;

type Fields = Record<string, unknown>;
const as = (step: Fields): Step => step as unknown as Step;

export const thankYou = (id: string = S.sms, extra: Fields = {}): Step =>
  as({ id, kind: 'send', channel: 'sms', name: 'Thank you text', body: 'Hi {{contact.first_name}}, thanks for getting in touch with Acme.', ...extra });
export const oneDay = (id: string = S.wait, extra: Fields = {}): Step => as({ id, kind: 'wait', for: { amount: 1, unit: 'days' }, ...extra });
export const tagStep = (id: string = S.tag, tag = 'followed-up', extra: Fields = {}): Step => as({ id, kind: 'tags', action: 'add', tags: [tag], ...extra });
export const emailStep = (id: string = S.email, extra: Fields = {}): Step => as({ id, kind: 'send', channel: 'email', subject: 'Still interested?', body: 'Just checking in.', ...extra });

export interface PathSpec {
  id: string;
  name: string;
  next: string | null;
}

export function bookedACall(paths: readonly PathSpec[], id: string = S.ifElse): Step {
  return as({
    id,
    kind: 'if-else',
    name: 'Booked a call?',
    branches: paths.map((p, i) => (i === paths.length - 1 ? { id: p.id, name: p.name, next: p.next } : { id: p.id, name: p.name, condition: { field: 'tags', op: 'contains', value: p.id }, next: p.next })),
  });
}

export const newLead = () => trigger(TRIGGERS.tagAdded, { tag: 'new-lead' });

export async function plainDraft(h: Harness, expect: Expect, name = NAME, who = USER, subAccount = 'Acme'): Promise<Workflow> {
  return draft(h, expect, name, chain([newLead()], [thankYou(), oneDay(), tagStep()]), { who, subAccount });
}

export async function branchingDraft(h: Harness, expect: Expect, name = NAME): Promise<Workflow> {
  const paths = [
    { id: 'booked', name: 'Booked a call', next: S.tag },
    { id: 'none', name: 'None of the above', next: S.email },
  ];
  return draft(h, expect, name, chain([newLead()], [thankYou(), bookedACall(paths), tagStep(S.tag, 'booked', { next: null }), emailStep(S.email, { next: null })]));
}

export type Saved = Step & { next?: string | null; name?: string; disabled?: boolean; branches?: { id: string; name?: string; next?: string | null }[] } & Fields;

export const stepOf = (d: Draft, id: string): Saved | undefined => d.steps.find((s) => s.id === id) as Saved | undefined;
export const nextOf = (d: Draft, id: string): string | null => stepOf(d, id)?.next ?? null;
export const ids = (d: Draft): string[] => d.steps.map((s) => s.id);
export const added = (d: Draft, before: Draft): Saved[] => d.steps.filter((s) => !before.steps.some((b) => b.id === s.id)) as Saved[];

export function mainLine(d: Draft): string[] {
  const out: string[] = [];
  for (let at = d.triggers[0]?.start ?? null; at !== null && !out.includes(at); ) {
    out.push(at);
    const step = stepOf(d, at);
    at = step?.branches?.length ? (step.branches[0]?.next ?? null) : (step?.next ?? null);
  }
  return out;
}

export async function savedWhen(h: Harness, expect: Expect, id: string, holds: (d: Draft, w: Workflow) => boolean, what: string, who = USER, subAccount = 'Acme', ms = WAIT): Promise<Workflow> {
  const until = Date.now() + ms;
  let last: Workflow | null = null;
  for (;;) {
    last = await get(h, expect, id, who, subAccount);
    if (holds(last.draft, last)) return last;
    if (Date.now() > until) throw new Error(`${what}: the saved draft never came to hold it; it reads ${JSON.stringify(last.draft.steps)}`);
    await pause(200);
  }
}

export async function unsaved(h: Harness, expect: Expect, before: Workflow, what: string, who = USER, subAccount = 'Acme', ms = 1_500): Promise<void> {
  await pause(ms);
  const after = await get(h, expect, before.id, who, subAccount);
  expect.equal(after.revision, before.revision, `${what}: the saved draft is unchanged`);
  expect.equal(after.draft.steps, before.draft.steps, `${what}: the saved steps are unchanged`);
}

export async function notesOf(h: Harness, expect: Expect, id: string, who = USER): Promise<{ workflow: string | null; steps: Record<string, string>; sticky: { id: string; text: string; nearStepId: string | null; color?: string }[] }> {
  const read = expect.done<{ notes: Awaited<ReturnType<typeof notesOf>> }>(await call(rest(h, who), W.WorkflowGet, { id }), 'reading the workflow');
  return read.notes;
}

export async function notesWhen(h: Harness, expect: Expect, id: string, holds: (n: Awaited<ReturnType<typeof notesOf>>) => boolean, what: string, ms = WAIT) {
  const until = Date.now() + ms;
  for (;;) {
    const notes = await notesOf(h, expect, id);
    if (holds(notes)) return notes;
    if (Date.now() > until) throw new Error(`${what}: the saved notes never came to hold it; they read ${JSON.stringify(notes)}`);
    await pause(200);
  }
}

export const logged = async (h: Harness, workflowId: string): Promise<number> => (await entries(h, workflowId)).length;

export async function oneEntry(h: Harness, expect: Expect, workflowId: string, before: number, what: string): Promise<number> {
  await pause(600);
  const now = await logged(h, workflowId);
  expect.equal(now - before, 1, `${what}: one Activity log entry`);
  return now;
}

export const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

export async function openCanvas(h: Harness, workflowId: string, who = USER, subAccount = 'Acme'): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount });
  await showCanvas(h, page, workflowId, subAccount);
  return page;
}

export async function showCanvas(h: Harness, page: BrowserPage, workflowId: string, subAccount = 'Acme'): Promise<void> {
  const browser = await h.browser();
  await page.goto(browser.path(subAccount, `automation/workflows/${workflowId}`));
  await canvasOf(page).waitFor({ state: 'visible', timeout: WAIT });
  await page.locator('.react-flow__node').first().waitFor({ state: 'visible', timeout: WAIT });
  await pause(400);
}

export const STEP_ITEMS = ['edit', 'rename', 'copy', 'cut', 'paste-after', 'duplicate', 'move-up', 'move-down', 'insert-before', 'insert-after', 'switch', 'note', 'delete'] as const;
export const NOTE_ITEMS = ['edit-sticky', 'colour-yellow', 'colour-blue', 'colour-green', 'colour-orange', 'colour-teal', 'colour-pink', 'delete-sticky'] as const;
export const CANVAS_ITEMS = ['paste', 'add-step', 'add-sticky', 'select-all', 'fit'] as const;

export const canvasOf = (page: BrowserPage): Locator => page.getByTestId('workflow-canvas');
export const stepNode = (page: BrowserPage, id: string): Locator => page.getByTestId(`step-${id}`);
export const menuOf = (page: BrowserPage): Locator => page.getByTestId('canvas-menu');
export const item = (page: BrowserPage, name: string): Locator => page.getByTestId(`canvas-menu-${name}`);

export async function isDisabled(locator: Locator): Promise<boolean> {
  await locator.waitFor({ state: 'visible', timeout: WAIT });
  const [data, aria] = await Promise.all([locator.getAttribute('data-disabled'), locator.getAttribute('aria-disabled')]);
  return data !== null || aria === 'true';
}

export async function disabledItems(page: BrowserPage, names: readonly string[]): Promise<Record<string, boolean>> {
  const out: Record<string, boolean> = {};
  for (const name of names) out[name] = await isDisabled(item(page, name));
  return out;
}

export async function menuFor(page: BrowserPage, target: 'step' | 'note' | 'canvas'): Promise<Locator> {
  const menu = page.locator(`[data-testid="canvas-menu"][data-target="${target}"]`);
  await menu.waitFor({ state: 'visible', timeout: WAIT });
  return menu;
}

export async function rightClick(page: BrowserPage, target: Locator): Promise<Point> {
  await target.waitFor({ state: 'visible', timeout: WAIT });
  const box = await target.boundingBox();
  if (!box) throw new Error('the element to right-click has no box');
  const at = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  await page.mouse.click(at.x, at.y, { button: 'right' });
  return at;
}

interface Dom {
  document: {
    querySelector(selector: string): { getBoundingClientRect(): { left: number; top: number; width: number; height: number } } | null;
    elementFromPoint(x: number, y: number): { closest(selector: string): unknown } | null;
  };
}

export async function emptySpot(page: BrowserPage): Promise<Point> {
  const spot = await page.evaluate(() => {
    const d = (globalThis as unknown as Dom).document;
    const box = d.querySelector('[data-testid="workflow-canvas"]')?.getBoundingClientRect();
    if (!box) return null;
    for (let fy = 0.2; fy < 0.95; fy += 0.05) {
      for (let fx = 0.04; fx < 0.96; fx += 0.04) {
        const x = box.left + box.width * fx;
        const y = box.top + box.height * fy;
        const el = d.elementFromPoint(x, y);
        if (!el || !el.closest('[data-testid="workflow-canvas"]')) continue;
        if (el.closest('.react-flow__node, .react-flow__panel, .react-flow__edge, .react-flow__edgelabel-renderer, button, input, a')) continue;
        return { x, y };
      }
    }
    return null;
  });
  if (!spot) throw new Error('the canvas has no empty spot to press');
  return spot;
}

export async function rightClickEmpty(page: BrowserPage): Promise<Point> {
  const at = await emptySpot(page);
  await page.mouse.click(at.x, at.y, { button: 'right' });
  return at;
}

export async function clickEmpty(page: BrowserPage): Promise<void> {
  const at = await emptySpot(page);
  await page.mouse.click(at.x, at.y);
}

export async function openStepMenu(page: BrowserPage, id: string): Promise<Locator> {
  await rightClick(page, stepNode(page, id));
  return menuFor(page, 'step');
}

export async function onStep(page: BrowserPage, id: string, name: string): Promise<void> {
  await openStepMenu(page, id);
  await choose(page, name);
}

export async function onCanvas(page: BrowserPage, name: string): Promise<void> {
  await rightClickEmpty(page);
  await menuFor(page, 'canvas');
  await choose(page, name);
}

export async function choose(page: BrowserPage, name: string): Promise<void> {
  await item(page, name).click({ timeout: WAIT });
}

export async function closeMenu(page: BrowserPage): Promise<void> {
  await page.keyboard.press('Escape');
  await menuOf(page).waitFor({ state: 'hidden', timeout: WAIT });
}

export async function saveText(page: BrowserPage, dialog: string, text: string): Promise<void> {
  await page.getByTestId(dialog).waitFor({ state: 'visible', timeout: WAIT });
  await page.getByTestId('canvas-menu-text').fill(text);
  await page.getByTestId('canvas-menu-save').click({ timeout: WAIT });
  await page.getByTestId(dialog).waitFor({ state: 'hidden', timeout: WAIT });
}

export async function pickStep(page: BrowserPage, query: string, choice: string): Promise<void> {
  await page.getByTestId('canvas-menu-find-step').fill(query);
  await page.getByTestId(`canvas-menu-step-${choice}`).click({ timeout: WAIT });
}

export async function isSelected(page: BrowserPage, id: string): Promise<boolean> {
  const node = stepNode(page, id);
  const [selected, pressed] = await Promise.all([node.getAttribute('data-selected'), node.getAttribute('aria-pressed')]);
  return selected === 'true' && pressed === 'true';
}

export async function selectedSteps(page: BrowserPage): Promise<string[]> {
  const found = await page.locator('[data-testid^="step-"][data-selected="true"]').evaluateAll((nodes) =>
    nodes.map((n) => (n as unknown as { getAttribute(name: string): string | null }).getAttribute('data-testid') ?? ''),
  );
  return found.map((t) => t.replace(/^step-/, '')).sort();
}

export async function selectedBecome(page: BrowserPage, want: readonly string[], ms = 5_000): Promise<string[]> {
  const sorted = [...want].sort();
  const until = Date.now() + ms;
  for (;;) {
    const now = await selectedSteps(page);
    if (JSON.stringify(now) === JSON.stringify(sorted) || Date.now() > until) return now;
    await pause(100);
  }
}

export async function toast(page: BrowserPage, text: string): Promise<string> {
  const found = page.getByTestId('toast').filter({ hasText: text }).first();
  const shown = await found.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
  if (!shown) {
    const all = await page.getByTestId('toast').allInnerTexts().catch(() => []);
    throw new Error(`no toast says "${text}"; toasts: ${JSON.stringify(all)}`);
  }
  return found.innerText();
}

export async function clipboardOf(page: BrowserPage): Promise<{ subAccountId: string; workflowId: string; steps: { id: string; kind: string }[] } | null> {
  const raw = await page.evaluate(() => (globalThis as unknown as { localStorage: { getItem(key: string): string | null } }).localStorage.getItem('madops.workflows.clipboard'));
  return raw ? (JSON.parse(raw) as { subAccountId: string; workflowId: string; steps: { id: string; kind: string }[] }) : null;
}

export const focusedTestId = (page: BrowserPage): Promise<string | null> =>
  page.evaluate(() => {
    const d = (globalThis as unknown as { document: { activeElement: { getAttribute(name: string): string | null } | null } }).document;
    return d.activeElement?.getAttribute('data-testid') ?? null;
  });

export const focusInWords = (page: BrowserPage): Promise<string> =>
  page.evaluate(() => {
    type El = { tagName: string; className: unknown; getAttribute(name: string): string | null; closest(selector: string): unknown };
    const d = (globalThis as unknown as { document: { activeElement: El | null } }).document;
    const el = d.activeElement;
    if (!el) return 'nothing';
    const inside = el.closest('[data-testid="workflow-canvas"]') ? 'inside the canvas' : 'outside the canvas';
    return `${el.tagName} ${el.getAttribute('data-testid') ?? ''} .${String(el.className).slice(0, 60)} (${inside})`;
  });

export const saveError = async (page: BrowserPage): Promise<string | null> => {
  const notice = page.getByTestId('save-error');
  return (await notice.isVisible()) ? notice.innerText() : null;
};

export async function inView(page: BrowserPage, target: Locator): Promise<boolean> {
  const [box, frame] = await Promise.all([target.boundingBox(), canvasOf(page).boundingBox()]);
  if (!box || !frame) return false;
  return box.x >= frame.x - 1 && box.y >= frame.y - 1 && box.x + box.width <= frame.x + frame.width + 1 && box.y + box.height <= frame.y + frame.height + 1;
}

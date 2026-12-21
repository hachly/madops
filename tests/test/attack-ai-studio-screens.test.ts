// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const check = (name: string) => attackCheck('ai-studio-screens.ts', name, { h, expect: acceptanceExpect });
const T = 600_000;

describe('the doors', () => {
  it('Sites opens the Build with AI dialog on the chosen type', () => check('Sites opens the Build with AI dialog on the chosen type'), T);
});

describe('describe it', () => {
  it('the page editor tracks each page as the website is drafted', () => check('the page editor tracks each page as the website is drafted'), T);
  it('regression: a draft being planned opens in the editor even when another type is chosen meanwhile', async () => {
    const staff = h.as('Acme Admin', { subAccount: 'Acme' }).driver('rest');
    type Draft = { id: string; projectId: string; status: string; pages: { path: string; state: string }[] };
    async function drafts() {
      return acceptanceExpect.done<{ generations: Draft[] }>(await staff.call('sites.generations.list', {}), 'read the business drafts').generations;
    }
    const before = new Set((await drafts()).map(draft => draft.id));
    const model = h.fakes.ai;
    const reset = model.reset.bind(model);
    const pendingAtReset: number[] = [];
    const observed = vi.spyOn(model, 'reset').mockImplementation(() => {
      pendingAtReset.push(model.pending());
      reset();
    });
    try {
      await check('a draft being planned opens in the editor even when another type is chosen meanwhile');
    } finally {
      observed.mockRestore();
    }
    expect(pendingAtReset, 'all scripted page drafts and reviews were consumed before cleanup').toEqual([0]);
    const created = (await drafts()).filter(draft => !before.has(draft.id));
    expect(created).toHaveLength(1);
    expect(created[0]?.projectId).toMatch(/^[0-9a-f-]{36}$/);
    expect(created[0]).toMatchObject({
      status: 'done',
      pages: ['/', '/services', '/emergencies', '/contact'].map(path => ({ path, state: 'done' })),
    });
  }, T);
  it('a form, a survey and a quiz each open in their builder with the assistant asked to build it', () => check('a form, a survey and a quiz each open in their builder with the assistant asked to build it'), T);
  it('regression: a builder opened from the Studio stays responsive and can be left', () => check('a builder opened from the Studio stays responsive and can be left'), T);
  it('words typed outlast a change of type and of tab', () => check('words typed outlast a change of type and of tab'), T);
});

describe('templates', () => {
  it('a template starts the Site from it and opens it; a type with none says so', () => check('a template starts the Site from it and opens it; a type with none says so'), T);
});

describe('a stopped draft', () => {
  it("Retry and Discard work on the canvas", () => check("a stopped draft's Retry and Discard work on the canvas"), T);
  it("Retry and Discard work in the Studio's recent drafts", () => check("a stopped draft's Retry and Discard work in the Studio's recent drafts"), T);
  it("another Sub-account's User never sees this one's drafts", () => check("another Sub-account's User never sees this one's drafts"), T);
  it('regression: a stopped draft says why in whole sentences', () => check('a stopped draft says why in whole sentences'), T);
  it("regression: a stopped draft's canvas card explains what was charged", () => check("a stopped draft's canvas card explains what was charged"), T);
  it('a draft that stops before it has a project shows Retry and Discard in the Studio, and both work', () => check('a draft that stops before it has a project shows Retry and Discard in the Studio, and both work'), T);
});

describe("the editor's box", () => {
  it('stops and reviews a private change and preserves legacy media controls', () => check("the page editor stops and reviews private changes and the legacy editor keeps picture and microphone controls"), T);
  it('frames the Ask box on the canvas with rounded corners', () => check("the page editor frames its Ask box with rounded corners"), T);
});

describe('keyboard', () => {
  it('the Studio is reached by keyboard, each stop showing where focus is', () => check('the Studio is reached by keyboard, each stop showing where focus is'), T);
});

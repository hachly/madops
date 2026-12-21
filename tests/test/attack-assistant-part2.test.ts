// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, it } from 'vitest';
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

const check = (name: string) => attackCheck('assistant-part2.ts', name, { h, expect: acceptanceExpect });
const T = 300_000;

describe('dictation into each AI box', () => {
  it("the ad draft's offer", () => check("the ad draft's offer box's mic writes what was said into it, and nothing is sent"), T);
  it("the blog posts' topic", () => check("the blog posts' topic box's mic writes what was said into it, and nothing is sent"), T);
  it('the course box', () => check("the course box's mic writes what was said into it, and nothing is sent"), T);
  it("the new site's prompt", () => check("the new site's prompt box's mic writes what was said into it, and nothing is sent"), T);
  it("the site editor's Ask AI, whose box grows to about ten lines", () => check("the site editor's Ask AI mic writes what was said into its box, and nothing is sent; the box grows to about ten lines"), T);
  it('regression: a refused dictation says why under the box', () => check('a refused dictation says why'), T);
});

describe("the assistant's answer", () => {
  it('lists each change with its own Undo, folds the reads, and Undo reverts the Record', () => check("the assistant lists each change with its own Undo, folds the reads, and Undo reverts the Record"), T);
});

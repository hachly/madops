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

const check = (name: string) => attackCheck('sites-studio.ts', name, { h, expect: acceptanceExpect });
const T = 300_000;

describe('a hostile model writing outside the Site', () => {
  it("writing site.json, a climbing path or another project's page file is refused and changes neither Site", () => check("the model writing site.json, a climbing path or another project's page file changes nothing"), T);
  it("an update or insert naming another project's page is refused and changes neither Site", () => check("an edit naming another project's page changes neither"), T);
  it('a new page at an address already taken never replaces the page there', () => check('a new page at an address already taken never replaces the page there'), T);
  it('a component the model writes reaches no network or metadata server while the page builds', () => check('a component the model writes reaches no network or metadata server while the page builds'), T);
});

describe('parked studio run steps', () => {
});

describe('parked studio run undo steps', () => {
});

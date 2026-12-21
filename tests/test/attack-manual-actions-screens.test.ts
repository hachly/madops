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

const check = (name: string) => attackCheck('manual-actions-screens.ts', name, { h, expect: acceptanceExpect });
const T = 300_000;

describe('Manual Actions', () => {
  it("regression: with nothing queued the page reads the list and says 'Nothing to do', and Start is off", async () => {
    await check('with nothing queued Manual Actions says Good work, nothing to do');
  }, T);

  it('regression: the workflow canvas adds a Manual call and a Manual text (its words and Assign to, blank meaning the owner) that save and publish', async () => {
    await check('the canvas adds Manual call and Manual text steps that save and publish');
  }, T);

  it("an Enrollment queues a call for the Contact's owner and a text for Kim with its merge fields filled, and the workflow goes on past them", async () => {
    await check('an Enrollment queues the call and the text and goes on');
  }, T);

  it('regression: the list names the Contact, workflow, who it is for and its type; Type, Workflow and Assigned to filter it; Done and Skip move a row and undo puts it back', async () => {
    await check('the list names, filters, completes, skips and undoes');
  }, T);

  it("regression: Start goes 1 of 3, 2 of 3, 3 of 3: Call asks the softphone, a text is prefilled and Send sends it by SMS, and the runner closes after the last", async () => {
    await check("Let's start goes through the pending ones in order");
  }, T);

  it('a Role that cannot see the Contact sees no row and gets not_found completing it; a skipped one cannot be completed; a Contact in the trash hides theirs', async () => {
    await check('only those who see the Contact see and complete its actions');
  }, T);
});

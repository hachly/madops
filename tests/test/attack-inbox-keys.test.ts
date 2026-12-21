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

const check = (name: string) => attackCheck('inbox-filters.ts', name, { h, expect: acceptanceExpect });

describe('web inbox', () => {
  it('the views menu offers Followed by me, which lists what the User follows', async () => {
    await check('the web inbox lists Followed by me');
  }, 300_000);

  it('the Filters popover filters by Last message: waiting on a reply, answered by us', async () => {
    await check('the web inbox filters by Last message');
  }, 300_000);

  it('ArrowDown and ArrowUp open the next and previous conversation', async () => {
    await check('Up and Down open the previous and next conversation');
  }, 300_000);

  it('/ focuses the search box and Enter the reply box', async () => {
    await check('/ focuses the search box and Enter the reply box');
  }, 300_000);

  it('Alt+S stars and unstars the open conversation', async () => {
    await check('Alt+S stars and unstars the open conversation');
  }, 300_000);

  it('regression: Alt+U marks the open conversation unread, and it stays unread', async () => {
    await check('Alt+U marks the open conversation unread and it stays unread');
  }, 300_000);

  it('Alt+R marks the open conversation read', async () => {
    await check('Alt+R marks the open conversation read');
  }, 300_000);

  it('Alt+E closes the open conversation', async () => {
    await check('Alt+E closes the open conversation');
  }, 300_000);

  it('Alt+E reopens the open conversation while closed ones are listed (Any status)', async () => {
    await check('Alt+E reopens the open conversation while closed ones are listed');
  }, 300_000);

  it('regression: in the default inbox, Alt+E reopens the conversation it just closed, still open on screen', async () => {
    await check('Alt+E reopens the open conversation from the default inbox');
  }, 300_000);

  it('no key acts while typing in a field or with the Filters popover open', async () => {
    await check('no inbox key acts while typing in a field or with a popover open');
  }, 300_000);

  it('no key acts with the New message dialog or the views menu open', async () => {
    await check('no inbox key acts with a dialog or a menu open');
  }, 300_000);

  it('Enter on the focused header Close button closes the conversation, and the reply box does not take it', async () => {
    await check('Enter on the focused Close button closes the conversation');
  }, 300_000);

  it('Enter on the focused Unread tab opens that tab', async () => {
    await check('Enter on the focused Unread tab opens it');
  }, 300_000);

  it('ArrowDown after clicking a row still opens the next conversation', async () => {
    await check('ArrowDown after clicking a row opens the next conversation');
  }, 300_000);

  it('on a touch device, Enter in a text reply starts a new line and sends nothing', async () => {
    await check('on a touch device Enter in a text reply starts a new line');
  }, 300_000);

  it('Enter sends a text reply and Shift+Enter starts a new line', async () => {
    await check('Enter sends a text reply and Shift+Enter starts a new line');
  }, 300_000);

  it('Enter sends a live chat reply', async () => {
    await check('Enter sends a live chat reply');
  }, 300_000);

});

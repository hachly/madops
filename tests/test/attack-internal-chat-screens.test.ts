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

const check = (name: string) => attackCheck('internal-chat-screens.ts', name, { h, expect: acceptanceExpect });
const T = 300_000;

describe('Internal chat', () => {
  it("regression: with no chat yet the list says 'No chats yet'", async () => {
    await check('with no chat yet the list says No chats yet');
  }, T);

  it('Sam starts a chat with Kim and sends with Enter; Kim sees it unread with its last message, reads it, and the badge clears', async () => {
    await check('Sam starts a chat with Kim and sends with Enter; Kim sees it unread and reads it');
  }, T);

  it('regression: with the chat open on both pages, an answer keeps the page working and shows on both', async () => {
    await check('with the chat open on both pages, an answer keeps the page working and reaches the other');
  }, T);

  it('two teammates and a group name make a named group, listed by that name', async () => {
    await check('two teammates and a name make a named group');
  }, T);

  it("a User who is no member opening the chat's address is told it could not be read and sees nothing of it", async () => {
    await check("a non-member opening the chat's address reads nothing of it");
  }, T);
});

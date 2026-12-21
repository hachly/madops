// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, it } from 'vitest';
import type { HarnessBrowser } from '../src/browser.ts';
import type { Harness } from '../src/index.ts';
import { bootShared } from './attack-shared.ts';
import { LOOKS, addDialogsSaveInView, sitesNewOffersBothWays, socialImportEndsOnTheFooter, webinarRegisteredAndWatched, type MadeWebinar } from './attack-create-dialogs.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await bootShared();
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

let made: MadeWebinar | null = null;

describe('the create dialogs, light and dark, desktop and phone', () => {
  it('Sites › New opens on Create manually or Create with AI with the own-assistant line; manually every type from the whole list and the list\'s type as one row with Change from Funnels, Websites and Webinars; with AI the description dialog on the list\'s type, a webinar its session then the editor', async () => {
    made = await sitesNewOffersBothWays({ h, browser }, LOOKS);
  }, 20 * 60_000);

  it('Add Contact and Add Company, their form taller than the window, save from where Save sits with nothing scrolled', () => addDialogsSaveInView({ h, browser }, LOOKS), 10 * 60_000);

  it('a webinar made in the dialog is registered for on its live page and watched by the visitor with Leave, the chat and the recording notice, and no microphone, camera or screen sharing', () => webinarRegisteredAndWatched({ h, browser }, LOOKS, made), 10 * 60_000);

  it("Import posts ends on the create footer at the dialog's bottom (Cancel, Check rows, Schedule 9 posts; once imported Done alone), every button inside it on a phone, and the Rejected rows download sits in the dialog's body and saves the three rejected rows with their reasons", () => socialImportEndsOnTheFooter({ h, browser }, LOOKS), 10 * 60_000);

  it('on a phone the completed import keeps the Rejected rows download and Undo in reach immediately', () => socialImportEndsOnTheFooter({ h, browser }, LOOKS.slice(2, 3), { keepToast: true }), 10 * 60_000);
});

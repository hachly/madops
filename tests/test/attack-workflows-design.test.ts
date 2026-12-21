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

const check = (name: string, theme: 'light' | 'dark' = 'light') => attackCheck('workflows-design.ts', name, { h, expect: acceptanceExpect, given: { theme } });
const T = 300_000;

describe.each(['light', 'dark'] as const)('the Workflows screens, %s', (theme) => {
  it('New workflow starts focus in its Name box, so a name typed at once lands there', () => check('New workflow starts focus in its Name box, so a name typed at once lands there', theme), T);

  it("a trigger's first step stands straight under it, and no two cards cover each other with one or two triggers", () =>
    check("a trigger's first step stands straight under it, and no two cards cover each other with one or two triggers", theme), T);
  it('Fit to screen leaves the toolbar and the zoom bar over no card', () => check('Fit to screen leaves the toolbar and the zoom bar over no card', theme), T);
  it("the map is hidden while a step's panel narrows the canvas, so it covers no step, and shown on the wide canvas", () =>
    check("the map is hidden while a step's panel narrows the canvas, so it covers no step, and shown on the wide canvas", theme), T);

  it("an if/else's last path reads None on the canvas, in its panel and in the run log, never its id", () =>
    check("an if/else's last path reads None on the canvas, in its panel and in the run log, never its id", theme), T);
  it("a find step's fixed paths read Found, Created and Several found on the canvas, and the run log says Branch: Found", () =>
    check("a find step's fixed paths read Found, Created and Several found on the canvas, and the run log says Branch: Found", theme), T);
  it('every step and trigger panel stands its labels above their fields, and cuts no picker or sender short', () =>
    check('every step and trigger panel stands its labels above their fields, and cuts no picker or sender short', theme), T);
  it("Write with AI stays inside the email step's panel, under the bars above it, and a long draft scrolls inside it and is put in", () =>
    check("Write with AI stays inside the email step's panel, under the bars above it, and a long draft scrolls inside it and is put in", theme), T);
  it("Write with AI from a Contact's note box (no side panel) opens whole inside the window, 8px clear of its edges, and as wide as its row of choices", () =>
    check("Write with AI from a Contact's note box (no side panel) opens whole inside the window, 8px clear of its edges, and as wide as its row of choices", theme), T);
  it('the publish switch says Paused, Unpublished or Draft at its off side and is named for what switching does; live it is as before', () =>
    check("the publish switch says Paused, Unpublished or Draft at its off side and is named for what switching does; live it is as before", theme), T);

  it('the run sheet is opaque without a backdrop filter, including with reduced transparency', () =>
    check('the run sheet is opaque without a backdrop filter, including with reduced transparency', theme), T);
  it('the versions sheet is opaque without a backdrop filter', () => check('the versions sheet is opaque without a backdrop filter', theme), T);
  it("the run sheet's first line names the trigger as the canvas does", () => check("the run sheet's first line names the trigger as the canvas does", theme), T);

  it('a Scheduler added with nothing set names Repeat, At and Smart list once each in plain words, and its filters say everyone on the smart list enters', () =>
    check('a Scheduler added with nothing set names Repeat, At and Smart list once each in plain words, and its filters say everyone on the smart list enters', theme), T);
  it("a Once schedule says the day it runs (as a draft, live and once passed), and every schedule's card says when it runs", () =>
    check("a Once schedule says the day it runs (as a draft, live and once passed), and every schedule's card says when it runs", theme), T);

  it("a new tag step's picker opens on the first click right after its name is typed", () => check("a new tag step's picker opens on the first click right after its name is typed", theme), T);
  it("typing a held step's name sends no save; choosing its tag saves it with that name and the notice goes", () =>
    check("typing a held step's name sends no save; choosing its tag saves it with that name and the notice goes", theme), T);
});

describe('where a dialog starts, now that dialogs start in their first field', () => {
  it('Move to (a folder picker first, in no form) starts focus on its folder picker, so a keyboard can choose at once', () =>
    check('Move to (a folder picker first, in no form) starts focus on its folder picker, so a keyboard can choose at once'), T);
  it('holds: the Erase dialog (no field, a destructive button, opened from a menu) starts on its close button, and Enter pressed at once erases no one', () =>
    check('the Erase dialog (no field, a destructive button, opened from a menu) starts on its close button, and Enter pressed at once erases no one'), T);
  it('holds: a dialog opened on a Contact picker (Add to workflow) opens no list and asks for no Contacts as it opens', () =>
    check('a dialog opened on a Contact picker (Add to workflow) opens no list and asks for no Contacts as it opens'), T);
  it('New client (a search first) starts in its search, which asks for nothing and picks nothing as focus lands, and takes what is typed', () =>
    check('New client (a search first) starts in its search, which asks for nothing and picks nothing as focus lands, and takes what is typed'), T);
  it("regression: Move to step (a step picker first inside a form, opened from a row menu) starts focus on its step picker the first time it opens, though the picker is drawn only once the workflow's version is read, and again when opened with the version known", () =>
    check("Move to step (a step picker first inside a form, opened from a row menu) starts focus on its step picker the first time it opens, though the picker is drawn only once the workflow's version is read, and again when opened with the version known"), T);
  it("Mark as lost (a reason picker first inside a form, opened from a card's menu) starts focus on the picker a person sees, and marks nothing lost as it opens", () =>
    check("Mark as lost (a reason picker first inside a form, opened from a card's menu) starts focus on the picker a person sees, and marks nothing lost as it opens"), T);
  it('regression: Copy to (a Sub-account picker first inside a form) starts focus on a field a person sees, and a key pressed changes nothing unseen', () =>
    check('Copy to (a Sub-account picker first inside a form) starts focus on a field a person sees, and a key pressed changes nothing unseen'), T);
});

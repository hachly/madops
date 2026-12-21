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

const check = (name: string) => attackCheck('conversations-inbox-screens-4.ts', name, { h, expect: acceptanceExpect });
const T = 300_000;

describe('Conversations › Analytics with nothing set', () => {
  it("with no SLA target and no wait it shows the notice linking to Settings › Ticket SLA and its empty state, and Reporting's tab row offers it", async () => {
    await check('Analytics with no target and no wait says so');
  }, T);
});

describe('the first-response SLA', () => {
  it("Settings › Ticket SLA saves the targets; a text waiting 12 minutes reads 'Due soon · 12m', at 36 minutes 'Overdue · 36m' by the texts' 30-minute target, and the mark goes once Sam answers", async () => {
    await check('rows show Due soon and Overdue as waits pass the marks and lose them once answered');
  }, T);

  it('the SLA filter (waiting, due soon, overdue) shows what conversations.list answers, and Waiting longest puts the longest wait first', async () => {
    await check('the SLA filter and Waiting longest follow conversations.list');
  }, T);
});

describe('Conversations › Analytics with waits', () => {
  it('the median, average, answered on time, breached and still waiting figures and the responder, channel and day tables follow conversations.response-report', async () => {
    await check("Analytics' figures and tables follow the response report");
  }, T);
});

describe('Trigger Links', () => {
  it("Conversations › Trigger Links lists the links; the reply box puts one in as 'Name: address' in a text and a named link in an email, and each Contact gets their own /go/ address", async () => {
    await check('Trigger Links in Conversations and the reply box give the Contact their own address');
  }, T);
});

describe('email fixes', () => {
  it("a formatted email's plain text part writes list items as '- item' and '1. item' lines with no blank line between", async () => {
    await check("a formatted email's plain text writes list items as lines");
  }, T);

  it('an older email folds when a newer one arrives while the thread is open, unless the User opened it, and Fold folds it back', async () => {
    await check('older emails fold as newer ones arrive unless opened, and Fold folds them back');
  }, T);
});

describe("an AI agent's answer in Analytics", () => {
  it("a Live AI agent's answer shows under 'AI agent' beside Sam in the responders table, which shows no name for him, never 'Another User', until the staff list answers", async () => {
    await check("an AI agent's answer counts in Analytics");
  }, T);
});

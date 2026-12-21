// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { admin, draftAgent, script } from './attack-ai.ts';
import { bootLifecycle, person } from './attack-payments-lifecycle.ts';
import { ok } from './attack-payments.ts';

it('only the expanded agent conversation history reads its visible Contacts, retaining filters and transcripts', async () => {
  const h = await bootLifecycle({ template: await acceptanceTemplate() });
  try {
    const staff = admin(h);
    const agent = await draftAgent(h, 'Workshop guide', { instructions: { prompt: 'Answer routine workshop questions.' } });
    const people = [];
    for (const name of ['Siri', 'Lou', 'Anika', 'Tessa', 'Ivo', 'Zen']) people.push(await person(h, name, 'Lane'));
    const voices = [...people, people[0]!];
    for (const [i, visitor] of voices.entries()) {
      script(h, [{ text: 'Your workshop ticket is number ' + (i + 1) + '.' }]);
      ok(await staff.call('live-ai-agents.test', { id: agent.id, contactId: visitor.id, message: 'Please confirm workshop ticket ' + (i + 1) + '.' }), 'ask the synthetic guide');
    }
    const log = ok<{ entries: { contactId: string }[] }>(await staff.call('live-ai-agents.log.list', { id: agent.id, limit: 50 }), 'read the seven conversations');
    expect(log.entries.map(entry => entry.contactId).sort()).toEqual(voices.map(p => p.id).sort());
    const browser = await h.browser();
    const page = await browser.page({ as: 'Acme Admin', subAccount: 'Acme' });
    try {
      const gets: string[] = [];
      const lists: URL[] = [];
      page.on('request', request => {
        const url = new URL(request.url());
        if (url.pathname.endsWith('/api/contacts/get')) gets.push(url.searchParams.get('id') ?? '');
        if (url.pathname.endsWith('/api/contacts/list') && url.searchParams.has('ids')) lists.push(url);
      });
      await page.goto(browser.path('Acme', 'ai-agents/agents/' + agent.id));
      await page.getByTestId('tab-deploy').click();
      const fold = page.getByTestId('section-log-fold');
      await fold.waitFor();
      expect(await page.getByTestId('log-entry').count()).toBe(0);
      expect({ gets, lists }).toEqual({ gets: [], lists: [] });
      await fold.click();
      const entries = page.getByTestId('log-entry');
      for (const p of people) await entries.getByText(p.firstName + ' Lane', { exact: true }).first().waitFor();
      expect(await entries.count()).toBe(7);
      expect(await entries.getByText(people[0]!.firstName + ' Lane', { exact: true }).count()).toBe(2);
      const expanded = { singles: [...gets], groups: lists.map(url => ({ ids: url.searchParams.getAll('ids').sort(), count: url.searchParams.get('count') })) };
      const chosen = people[3]!;
      await entries.filter({ hasText: chosen.firstName + ' Lane' }).click();
      const transcript = page.getByTestId('log-entry-sheet');
      await transcript.getByText('Please confirm workshop ticket 4.', { exact: true }).waitFor();
      await transcript.getByText('Your workshop ticket is number 4.', { exact: true }).waitFor();
      await page.keyboard.press('Escape');
      const show = page.getByRole('combobox', { name: 'Show', exact: true });
      await show.click();
      await page.getByRole('option', { name: 'Customers only' }).click();
      await page.getByText('Nothing in the log yet', { exact: true }).waitFor();
      expect(await entries.count()).toBe(0);
      await show.click();
      await page.getByRole('option', { name: 'Tests only' }).click();
      await entries.getByText(chosen.firstName + ' Lane', { exact: true }).waitFor();
      expect(await entries.count()).toBe(7);
      expect(expanded).toEqual({ singles: [], groups: [{ ids: people.map(p => p.id).sort(), count: 'false' }] });
    } finally { await page.context().close(); }
  } finally { await h.close(); }
}, 180_000);

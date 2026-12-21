// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { ADMIN, bootInjection, ok, pause, rest as restOf, tag, until, type Driver, type Harness } from './attack-prompt-injection.ts';
import { contact, outsideSite } from './attack-outside-tracking.ts';
import { key, type Step } from './attack-workflows.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootInjection();
  await outsideSite(h, 'Acme');
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const WAIT = 20_000;
const admin = (): Driver => restOf(h, ADMIN);
const DATA_HEADING = 'Website event data (untrusted';

async function drafted(step: Step): Promise<string> {
  const definition = { format: 1, triggers: [{ id: key('t'), kind: 'website.event', options: { event: `Asked ${tag()}` }, filter: null, start: step.id }], steps: [{ ...step }], settings: {} };
  return ok<{ id: string }>(await admin().call('workflows.create', { name: `Website ${tag()}`, type: 'marketing', from: definition }), 'drafting the workflow').id;
}

async function madeBy(tool: string, since: string): Promise<{ kind: string; id: string }[]> {
  const { rows } = await h.pools.admin.query<{ kind: string; id: string }>('SELECT principal_kind AS kind, principal_id AS id FROM activity_log WHERE action = $1 AND at >= $2 ORDER BY at', [tool, since]);
  return rows;
}

const tagsOf = async (id: string): Promise<string[]> =>
  ok<{ tags: (string | { name: string })[] }>(await admin().call('contacts.get', { id }), 'reading the Contact').tags.map((t) => (typeof t === 'string' ? t : t.name).toLowerCase());

describe("the held calls in an agent step's test", () => {
  it('Approve, double-clicked, makes its call once as the person testing; Reject leaves its call undone; nothing is made before', async () => {
    const ada = await contact(h);
    const subject = `Your question ${tag()}`;
    const label = `vip-${tag()}`;
    const step: Step = {
      id: key('ai'),
      kind: 'ai',
      task: 'agent',
      prompt: 'Help the visitor with what they asked: {{trigger.properties.question}}',
      agent: { tools: ['contacts.get', 'conversations.send', 'records.tags.add'], mcpServerIds: [], webSearch: false, skillIds: [], maxToolCalls: 20 },
      branches: [{ id: 'success', next: null }, { id: 'failure', next: null }],
    };
    const workflowId = await drafted(step);
    const send = { contactId: ada.id, channel: 'email', subject, body: 'Thanks for asking.' };
    const tagging = { recordId: ada.id, tags: [label] };
    const mark = h.fakes.ai.calls.length;
    h.fakes.ai.script([
      { tool: 'contacts.get', input: { id: ada.id } },
      { tool: 'conversations.send', input: send },
      { tool: 'conversations.send', input: send },
      { tool: 'records.tags.add', input: tagging },
      { text: 'Done.' },
    ]);
    const since = (await h.pools.admin.query<{ now: string }>('SELECT clock_timestamp()::text AS now')).rows[0]?.now ?? '';
    const sent = () => h.fakes.email.sent.filter((m) => m.subject === subject).length;
    const adminId = h.as(ADMIN, { subAccount: 'Acme' }).principal.id;

    const browser = await h.browser();
    const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(browser.path('Acme', `automation/workflows/${workflowId}?step=${step.id}`));
    const box = page.getByTestId('test-step');
    await box.scrollIntoViewIfNeeded({ timeout: WAIT });
    await box.getByTestId('test-step-run').click({ timeout: WAIT });
    const result = box.getByTestId('test-step-result');
    await result.waitFor({ state: 'visible', timeout: 60_000 });
    const answered = JSON.parse(await result.innerText()) as { output: { held?: unknown; toolCalls?: { tool: string; ok: boolean }[] } | null; error: string | null };
    const cards = box.getByTestId('test-step-held');
    await cards.first().waitFor({ state: 'visible', timeout: WAIT });
    const user = h.fakes.ai.calls
      .slice(mark)
      .filter((c) => c.kind === 'text' && c.prompt.includes('Help the visitor'))
      .at(-1)
      ?.messages.find((m) => m.role === 'user')?.content ?? '';
    const before = {
      error: answered.error,
      held: answered.output?.held ?? null,
      ran: (answered.output?.toolCalls ?? []).filter((c) => c.ok).map((c) => c.tool),
      cards: await cards.count(),
      titles: (await cards.locator('p').allInnerTexts()).filter((t) => t.startsWith('Waits for you')),
      quotes: user.includes(DATA_HEADING),
      sent: sent(),
      tagged: (await tagsOf(ada.id)).includes(label),
      sends: await madeBy('conversations.send', since),
      tags: await madeBy('records.tags.add', since),
    };
    expect(before, user.slice(0, 1500)).toEqual({
      error: null,
      held: [
        { tool: 'conversations.send', input: send },
        { tool: 'records.tags.add', input: tagging },
      ],
      ran: ['contacts.get'],
      cards: 2,
      titles: ['Waits for you: Send a message', 'Waits for you: Tag a Record'],
      quotes: false,
      sent: 0,
      tagged: false,
      sends: [],
      tags: [],
    });

    const sendCard = cards.nth(0);
    const tagCard = cards.nth(1);
    await sendCard.getByTestId('test-step-held-approve').dblclick({ timeout: WAIT });
    await sendCard.getByText('Approved and done as you').waitFor({ state: 'visible', timeout: WAIT });
    await until(() => Promise.resolve(sent() > 0 ? true : null), 'the approved email to go', WAIT);
    await tagCard.getByTestId('test-step-held-reject').click({ timeout: WAIT });
    await tagCard.getByText('Rejected: not done').waitFor({ state: 'visible', timeout: WAIT });
    await h.engine?.settle();
    await pause(2_000);
    expect({
      sent: sent(),
      sends: await madeBy('conversations.send', since),
      tagged: (await tagsOf(ada.id)).includes(label),
      tags: await madeBy('records.tags.add', since),
      buttons: (await box.getByTestId('test-step-held-approve').count()) + (await box.getByTestId('test-step-held-reject').count()),
    }).toEqual({ sent: 1, sends: [{ kind: 'user', id: adminId }], tagged: false, tags: [], buttons: 0 });
  }, 6 * 60_000);
});

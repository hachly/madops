// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import * as O from '../contracts/opportunities.ts';
import { channelAccount } from '../_support/messaging.ts';
import { LEE, SMS_TOOLS, USER, VIEW_ONLY, chain, done, draft, rest, userId, withRole, type Step } from './helpers-build.ts';
import {
  CANVAS_TOOLS, MOD, NAME, S, canvasOf, closeMenu, isDisabled, item, mainLine, menuFor, newLead, nextOf, oneDay, onStep, openCanvas, openStepMenu, pause, plainDraft, rightClick, savedWhen,
  selectedBecome, showCanvas, stepNode, stepOf, thankYou, toast, unsaved,
} from './canvas-support.ts';

const PIPELINE_TOOLS = ['pipelines.list', 'pipelines.create'] as const;

export const uses: BindingFile['uses'] = {
  'workflows.canvas.clipboard.ac1': [...CANVAS_TOOLS],
  'workflows.canvas.clipboard.ac2': [...CANVAS_TOOLS],
  'workflows.canvas.clipboard.ac3': [...CANVAS_TOOLS, ...PIPELINE_TOOLS],
  'workflows.canvas.clipboard.ac4': [...CANVAS_TOOLS, ...SMS_TOOLS],
};

async function sales(h: Harness, expect: Expect, subAccount: string): Promise<{ id: string; name: string }> {
  const admin = rest(h, `${subAccount} Admin`, subAccount);
  const list = await done(expect, admin, O.PipelineList, {}, `listing ${subAccount}'s pipelines`);
  const found = list.pipelines.find((p) => p.name === 'Sales');
  if (found) return found;
  return done(expect, admin, O.PipelineCreate, { name: 'Sales', stages: [{ name: 'New' }, { name: 'Proposal' }] }, `adding 'Sales' to ${subAccount}`);
}

const cedarDraft = (h: Harness, expect: Expect) => draft(h, expect, 'Cedar follow-up', chain([newLead()], [oneDay()]), { who: LEE, subAccount: 'Cedar' });

const ofKind = (page: Awaited<ReturnType<typeof openCanvas>>, kind: string) => page.locator(`[data-testid^="step-"][data-kind="${kind}"]`).first();

export default {
  'workflows.canvas.clipboard.ac1': async ({ h, expect }) => {
    const first = await plainDraft(h, expect);
    const second = await draft(h, expect, 'Quote follow-up', chain([newLead()], [oneDay()]));
    const page = await openCanvas(h, first.id);
    await onStep(page, S.sms, 'copy');
    await toast(page, '1 step copied');
    const tab = await page.context().newPage();
    await showCanvas(h, tab, second.id);
    await onStep(tab, S.wait, 'paste-after');
    const saved = await savedWhen(h, expect, second.id, (d) => nextOf(d, S.wait) !== null, "a step pasted after the wait in 'Quote follow-up'");
    const copyId = nextOf(saved.draft, S.wait) ?? '';
    const copy = stepOf(saved.draft, copyId);
    expect.equal({ name: copy?.name, body: copy?.['body'] }, { name: 'Thank you text', body: stepOf(first.draft, S.sms)?.['body'] }, "a copy of 'Thank you text' with the same text");
    expect.equal(mainLine(saved.draft), [S.wait, copyId], 'saved after the wait');
    await unsaved(h, expect, first, "'New lead follow-up'", USER, 'Acme', 0);
  },

  'workflows.canvas.clipboard.ac3': async ({ h, expect }) => {
    const [birchSales, cedarSales] = [await sales(h, expect, 'Birch'), await sales(h, expect, 'Cedar')];
    const opportunity = { id: 'opportunity-1', kind: 'opportunity', pipelineId: birchSales.id } as unknown as Step;
    const birch = await draft(h, expect, NAME, chain([newLead()], [opportunity]), { who: LEE, subAccount: 'Birch' });
    const cedar = await cedarDraft(h, expect);
    const page = await openCanvas(h, birch.id, LEE, 'Birch');
    await onStep(page, 'opportunity-1', 'copy');
    await toast(page, '1 step copied');
    await showCanvas(h, page, cedar.id, 'Cedar');
    await onStep(page, S.wait, 'paste-after');
    const said = await toast(page, 'Pasted.');
    expect.ok(said.includes('1 setting'), `the paste says 1 setting was cleared: ${said}`);
    const pasted = ofKind(page, 'opportunity');
    await pasted.waitFor({ state: 'visible', timeout: 10_000 });
    const until = Date.now() + 10_000;
    let text = '';
    while (!(text = await pasted.innerText()).includes('Not saved yet') && Date.now() < until) await pause(100);
    expect.ok(text.includes('Not saved yet'), `the pasted step waits on the canvas marked 'Not saved yet': ${text}`);
    const pastedId = ((await pasted.getAttribute('data-testid')) ?? '').replace(/^step-/, '');
    await unsaved(h, expect, cedar, 'while the pipeline is not chosen', LEE, 'Cedar', 1_500);
    await pasted.click();
    const panel = page.getByTestId('step-panel');
    await panel.waitFor({ state: 'visible', timeout: 10_000 });
    await panel.getByRole('combobox', { name: 'Pipeline' }).click();
    await page.getByRole('option', { name: 'Sales' }).click();
    const saved = await savedWhen(h, expect, cedar.id, (d) => nextOf(d, S.wait) === pastedId, 'the step and the wait saved once the pipeline is chosen', LEE, 'Cedar');
    expect.equal(stepOf(saved.draft, pastedId)?.['pipelineId'], cedarSales.id, "the step is saved in Cedar's 'Sales'");
  },

  'workflows.canvas.clipboard.ac4': async ({ h, expect }) => {
    const number = await channelAccount(h, expect, 'Birch main number');
    const lee = userId(h, LEE);
    const task = { id: 'task-1', kind: 'task', title: 'Call them back', assignee: { userId: lee } } as unknown as Step;
    const birch = await draft(h, expect, NAME, chain([newLead()], [thankYou(S.sms, { channelAccountId: number.id }), task]), { who: LEE, subAccount: 'Birch' });
    const cedar = await cedarDraft(h, expect);
    const page = await openCanvas(h, birch.id, LEE, 'Birch');
    await stepNode(page, S.sms).click({ modifiers: ['Shift'] });
    await stepNode(page, 'task-1').click({ modifiers: ['Shift'] });
    await selectedBecome(page, [S.sms, 'task-1']);
    await rightClick(page, stepNode(page, S.sms));
    await menuFor(page, 'step');
    await item(page, 'copy').click();
    await toast(page, '2 steps copied');
    await showCanvas(h, page, cedar.id, 'Cedar');
    await onStep(page, S.wait, 'paste-after');
    const said = await toast(page, 'Pasted.');
    expect.ok(said.includes('1 setting'), `the paste says 1 setting was cleared: ${said}`);
    const saved = await savedWhen(h, expect, cedar.id, (d) => mainLine(d).length === 3, "both steps saved in Cedar's draft", LEE, 'Cedar');
    const [, smsId = '', taskId = ''] = mainLine(saved.draft);
    const sms = stepOf(saved.draft, smsId);
    expect.equal({ kind: sms?.kind, body: sms?.['body'], channelAccount: sms?.['channelAccountId'] ?? null }, { kind: 'send', body: stepOf(birch.draft, S.sms)?.['body'], channelAccount: null }, "the SMS step keeps its text and has no Channel account");
    expect.equal((stepOf(saved.draft, taskId)?.['assignee'] as { userId?: string } | undefined)?.userId, lee, 'the task step is still for Lee');
  },

  'workflows.canvas.clipboard.ac2': async ({ h, expect }) => {
    const first = await plainDraft(h, expect);
    const second = await draft(h, expect, 'Quote follow-up', chain([newLead()], [oneDay()]));
    await withRole(h, USER, VIEW_ONLY, async () => {
      const page = await openCanvas(h, first.id);
      await onStep(page, S.sms, 'copy');
      await toast(page, '1 step copied');
      await showCanvas(h, page, second.id);
      await openStepMenu(page, S.wait);
      expect.ok(await isDisabled(item(page, 'paste-after')), "'Paste after' is disabled");
      await closeMenu(page);
      await canvasOf(page).focus();
      await page.keyboard.press(`${MOD}+v`);
      await pause(1_500);
      expect.equal(await page.locator('.react-flow__node-step').count(), 1, "'Ctrl+V' adds nothing to the canvas");
      await unsaved(h, expect, second, "'Quote follow-up'", USER, 'Acme', 0);
    });
  },
} satisfies Bindings;

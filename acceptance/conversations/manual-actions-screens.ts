// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import * as C from '../contracts/contacts.ts';
import * as W from '../contracts/workflows.ts';
import { USER, channelAccount, smsTo } from '../_support/messaging.ts';
import { cast, done, poll, rest, userId, withRole } from '../_support/steps.ts';
import { enrol, settle } from '../_support/workflows.ts';
import { freshPhone } from './people.ts';
import { onStep, openCanvas, pickStep, plainDraft, S } from '../workflows/canvas-support.ts';

const WAIT = 20_000;
const KIM = 'Kim';
type Locator = ReturnType<BrowserPage['locator']>;

interface Action {
  id: string;
  contactId: string;
  kind: 'call' | 'sms';
  message: string | null;
  assigneeId: string | null;
  workflowId: string | null;
  status: 'pending' | 'done' | 'skipped';
  doneBy: string | null;
}

async function opened(h: Harness, who: string, where: string): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(browser.path('Acme', where));
  return page;
}

async function closing(...pages: (BrowserPage | undefined)[]): Promise<void> {
  for (const page of pages) await page?.context().close().catch(() => undefined);
}

const visible = (l: Locator, ms = WAIT): Promise<boolean> => l.waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);

async function pageText(page: BrowserPage): Promise<string> {
  return JSON.stringify((await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 900));
}

async function raw<T>(h: Harness, expect: Expect, who: string, tool: string, input: Record<string, unknown>, what: string): Promise<T> {
  return expect.done<T>(await rest(h, who).call(tool, input), what);
}

const actions = (h: Harness, expect: Expect, input: Record<string, unknown> = {}, who = USER) =>
  raw<{ actions: Action[] }>(h, expect, who, 'conversations.manual-actions.list', { limit: 200, ...input }, 'listing manual actions').then((r) => r.actions);

async function owned(h: Harness, expect: Expect, name: string) {
  return cast(h, expect, name, { phone: freshPhone(), ownerId: userId(h, USER) });
}

async function clearQueue(h: Harness, expect: Expect): Promise<void> {
  for (const a of await actions(h, expect)) await raw(h, expect, USER, 'conversations.manual-actions.skip', { id: a.id }, 'clearing the queue');
}

async function manualWorkflow(h: Harness, expect: Expect, name: string): Promise<{ id: string; tag: string }> {
  const tag = `Followed up ${Date.now().toString(36)}`;
  const steps = [
    { id: 'call-1', kind: 'manual-action', action: 'call', next: 'sms-1' },
    { id: 'sms-1', kind: 'manual-action', action: 'sms', message: 'Hi {{contact.first_name}}, can we confirm your fitting on Friday?', assignee: { userId: userId(h, KIM) }, next: 'tag-1' },
    { id: 'tag-1', kind: 'tags', action: 'add', tags: [tag], next: null },
  ];
  const made = await raw<{ id: string }>(h, expect, USER, 'workflows.create', { name, type: 'marketing', from: { format: W.FORMAT, triggers: [], steps, settings: {} } }, `creating '${name}'`);
  await raw(h, expect, USER, 'workflows.publish', { id: made.id }, `publishing '${name}'`);
  return { id: made.id, tag };
}

async function emptyQueue(h: Harness, expect: Expect): Promise<void> {
  expect.equal((await actions(h, expect)).length, 0, 'the harness starts with no manual action');
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations/manual-actions');
    expect.ok(await visible(page.getByTestId('manual-actions')), `Conversations › Manual Actions opens: ${await pageText(page)}`);
    const empty = page.getByTestId('manual-empty');
    expect.ok(await visible(empty, 10_000), `with nothing queued it shows its empty state: ${await pageText(page)}`);
    await page.waitForTimeout(1_000);
    const said = await pageText(page);
    expect.ok(!said.includes('could not be read'), `the list was read, not failed (an empty state over a failed read says nothing true): ${said}`);
    expect.ok((await empty.innerText()).includes('Nothing to do'), `in these words: '${await empty.innerText()}'`);
    expect.equal(await page.getByTestId('manual-start').isDisabled(), true, "Start is off with nothing to do");
  } finally {
    await closing(page);
  }
}

async function builderSteps(h: Harness, expect: Expect): Promise<void> {
  const made = await plainDraft(h, expect, `Fitting follow-up ${Date.now().toString(36)}`);
  const stepsOf = async () => (await raw<{ draft: { steps: { id: string; kind: string; action?: string; message?: string; assignee?: unknown; next?: string | null }[] } }>(h, expect, USER, 'workflows.get', { id: made.id }, 'reading the draft')).draft.steps;
  let page: BrowserPage | undefined;
  try {
    page = await openCanvas(h, made.id);
    await onStep(page, S.tag, 'insert-after');
    await pickStep(page, 'Manual call', 'manual-call');
    const call = await poll(async () => (await stepsOf()).find((s) => s.kind === 'manual-action' && s.action === 'call') ?? null, 'the manual call saved', 15_000);
    expect.equal((await stepsOf()).find((s) => s.id === S.tag)?.next, call.id, 'the manual call follows the tag step');
    await page.keyboard.press('Escape');
    await onStep(page, call.id, 'insert-after');
    await pickStep(page, 'Manual text', 'manual-sms');
    const panel = page.getByTestId('step-panel');
    expect.ok(await visible(panel, 10_000), `the manual text's panel opens: ${await pageText(page)}`);
    const words = 'Hi {{contact.first_name}}, your fitting is on Friday.';
    await panel.getByLabel('Message').fill(words);
    const picker = panel.locator('[aria-label^="Assign to"]').first();
    expect.ok(await visible(picker, 5_000), `the panel has Assign to: ${JSON.stringify(await panel.innerText())}`);
    expect.ok((await picker.innerText()).includes("The Contact's owner"), `blank, Assign to says the Contact's owner: '${await picker.innerText()}'`);
    await picker.click();
    await page.getByRole('combobox').last().fill('Kim');
    await page.getByRole('option').filter({ hasText: 'Kim' }).first().click({ timeout: 10_000 });
    const text = await poll(async () => {
      const s = (await stepsOf()).find((x) => x.kind === 'manual-action' && x.action === 'sms');
      return s && s.message === words && JSON.stringify(s.assignee) === JSON.stringify({ userId: userId(h, KIM) }) ? s : null;
    }, 'the manual text saved with its words and Kim', 15_000).catch(async () => {
      throw new Error(`the manual text did not save as typed: ${JSON.stringify((await stepsOf()).filter((x) => x.kind === 'manual-action'))}`);
    });
    expect.equal((await stepsOf()).find((s) => s.id === call.id)?.next, text.id, 'the manual text follows the manual call');
  } finally {
    await closing(page);
  }
  await raw(h, expect, USER, 'workflows.publish', { id: made.id }, 'publishing the workflow with its manual steps');
}

async function enrollmentQueues(h: Harness, expect: Expect): Promise<void> {
  await clearQueue(h, expect);
  const wf = await manualWorkflow(h, expect, `Fitting confirmations ${Date.now().toString(36)}`);
  const a = await owned(h, expect, 'Ada Lovelace');
  const started = await enrol(h, expect, wf.id, a.id);
  const e = await settle(h, expect, started.id);
  expect.ok(e.status !== 'active' || e.waitingOn === null, `the Enrollment rests: ${e.status}`);
  const queued = (await actions(h, expect, { workflowId: wf.id })).filter((x) => x.contactId === a.id);
  const call = queued.find((x) => x.kind === 'call');
  const sms = queued.find((x) => x.kind === 'sms');
  expect.equal(
    { call: call && { status: call.status, assignee: call.assigneeId, message: call.message }, sms: sms && { status: sms.status, assignee: sms.assigneeId, message: sms.message } },
    { call: { status: 'pending', assignee: userId(h, USER), message: null }, sms: { status: 'pending', assignee: userId(h, KIM), message: 'Hi Ada, can we confirm your fitting on Friday?' } },
    'the call is queued for Ada\'s owner Sam, the text for Kim with Ada\'s name filled in',
  );
  const contact = await done(expect, rest(h, USER), C.ContactGet, { id: a.id }, 'reading Ada');
  expect.ok(JSON.stringify(contact).includes(wf.tag), `the workflow went on past the manual steps to the tag step: Ada's tags ${JSON.stringify((contact as { tags?: unknown }).tags)}`);
}

const rowsOf = (page: BrowserPage) => page.getByTestId('manual-row');

async function listAndFilters(h: Harness, expect: Expect): Promise<void> {
  await clearQueue(h, expect);
  const name = `Kitchen fittings ${Date.now().toString(36)}`;
  const wf = await manualWorkflow(h, expect, name);
  const b = await owned(h, expect, 'Bob');
  await settle(h, expect, (await enrol(h, expect, wf.id, b.id)).id);
  const queued = await actions(h, expect);
  expect.equal(queued.map((x) => x.kind).sort(), ['call', 'sms'], `Bob's call and text are queued: ${JSON.stringify(queued)}`);
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations/manual-actions');
    const table = page.getByTestId('manual-table');
    expect.ok(await visible(table), `the list shows its table: ${await pageText(page)}`);
    expect.equal(await rowsOf(page).count(), 2, 'two rows');
    const namedRows = rowsOf(page).filter({ hasText: 'Bob' }).filter({ hasText: name });
    await namedRows.filter({ hasText: /Sam|You/ }).first().waitFor({ state: 'visible', timeout: WAIT });
    await namedRows.filter({ hasText: 'Kim' }).first().waitFor({ state: 'visible', timeout: WAIT });
    const texts = (await rowsOf(page).allInnerTexts()).map((r) => r.replace(/\s+/g, ' '));
    const callRow = texts.find((r) => r.includes('Call')) ?? '';
    const textRow = texts.find((r) => r.includes('Text')) ?? '';
    expect.ok(callRow.includes('Bob') && callRow.includes(name) && /Sam|You/.test(callRow), `the call's row names Bob, the workflow and Sam: '${callRow}'`);
    expect.ok(textRow.includes('Bob') && textRow.includes(name) && textRow.includes('Kim'), `the text's row names Bob, the workflow and Kim: '${textRow}'`);
    const contactLink = rowsOf(page).first().locator(`a[href$="/contacts/${b.id}"]`);
    expect.equal(await contactLink.count(), 1, "the Contact's name links to their record");

    await page.getByTestId('manual-kind').click();
    await page.getByRole('option').filter({ hasText: /^Calls?$/ }).first().click({ timeout: 10_000 });
    await page.waitForTimeout(800);
    expect.equal((await rowsOf(page).allInnerTexts()).map((r) => r.includes('Call')), [true], 'Type Call lists only the call');
    await page.getByTestId('manual-kind').click();
    await page.getByRole('option').first().click();
    await page.locator('[aria-label^="Assigned to"], [aria-label^="Assign"]').first().click();
    await page.getByRole('combobox').last().fill('Kim');
    await page.getByRole('option').filter({ hasText: 'Kim' }).first().click({ timeout: 10_000 });
    await page.waitForTimeout(800);
    expect.equal((await rowsOf(page).allInnerTexts()).map((r) => r.includes('Kim')), [true], 'Assigned to Kim lists only her text');
    await page.reload();
    await table.waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId('manual-workflow').click();
    await page.getByRole('option', { name, exact: true }).click({ timeout: 10_000 });
    await page.waitForTimeout(800);
    expect.equal(await rowsOf(page).count(), 2, 'Workflow lists both of its actions');

    const callRowEl = rowsOf(page).filter({ hasText: 'Call' });
    await callRowEl.getByTestId('manual-done').click();
    await poll(async () => ((await rowsOf(page as BrowserPage).count()) === 1 ? true : null), 'the done call to leave the pending list', 10_000);
    const call = queued.find((x) => x.kind === 'call');
    expect.equal((await actions(h, expect, { status: 'done' })).find((x) => x.id === call?.id)?.doneBy, userId(h, USER), 'it is done, by Sam');
    await page.getByRole('button', { name: 'Undo' }).last().click({ timeout: 10_000 });
    await poll(async () => ((await actions(h, expect)).some((x) => x.id === call?.id) ? true : null), 'the call back in the queue after undo', 15_000);
    await page.getByTestId('manual-status-done').click();
    await page.waitForTimeout(800);
    expect.equal(await page.getByTestId('manual-empty').isVisible(), true, 'after undo nothing shows under Done');
    await page.getByTestId('manual-status-pending').click();
    await poll(async () => ((await rowsOf(page as BrowserPage).count()) === 2 ? true : null), 'both pending again', 10_000);

    await rowsOf(page).filter({ hasText: 'Text' }).getByTestId('manual-skip').click();
    await poll(async () => ((await rowsOf(page as BrowserPage).count()) === 1 ? true : null), 'the skipped text to leave the pending list', 10_000);
    await page.getByTestId('manual-status-skipped').click();
    expect.ok(await visible(rowsOf(page).filter({ hasText: 'Text' }), 10_000), 'it shows under Skipped');
  } finally {
    await closing(page);
  }
}

async function runner(h: Harness, expect: Expect): Promise<void> {
  await clearQueue(h, expect);
  await channelAccount(h, expect, 'Acme main number');
  const a = await owned(h, expect, 'Ada L.');
  const b = await owned(h, expect, 'Bob');
  const c = await owned(h, expect, 'Cy');
  const make = (contactId: string, kind: 'call' | 'sms', message?: string) =>
    raw<Action>(h, expect, USER, 'conversations.manual-actions.create', { contactId, kind, ...(message ? { message } : {}) }, `queueing a ${kind}`);
  const first = await make(a.id, 'call');
  const words = 'Hi Bob, your new wardrobe arrives tomorrow at 10am.';
  const second = await make(b.id, 'sms', words);
  const third = await make(c.id, 'call');
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations/manual-actions');
    expect.ok(await visible(page.getByTestId('manual-table')), `the list shows: ${await pageText(page)}`);
    await page.getByTestId('manual-start').click();
    const run = page.getByTestId('manual-runner');
    expect.ok(await visible(run, 10_000), "Start opens the runner");
    const title = async () => ((await run.innerText()).match(/\d+ of \d+/) ?? [''])[0];
    expect.equal(await title(), '1 of 3', 'it starts at 1 of 3');
    expect.ok(await visible(run.getByTestId('manual-call'), 5_000), 'the first, a call, offers Call');
    await run.getByTestId('manual-call').click();
    const dialer = page.getByTestId('dialer');
    expect.ok(await visible(dialer, 10_000), `Call opens the softphone's dialer: ${await pageText(page)}`);
    const dialContact = dialer.getByTestId('dial-contact').filter({ hasText: 'Ada' });
    expect.ok(await visible(dialContact), `with Ada L. to call: '${await dialer.innerText()}'`);
    await run.getByTestId('manual-runner-done').click();
    await page.waitForTimeout(800);
    const second2 = { title: await title(), text: await run.getByTestId('manual-text').inputValue().catch(() => null) };
    expect.equal(second2, { title: '2 of 3', text: words }, 'after Done the runner shows the second, Bob\'s text, prefilled, as 2 of 3');
    const mark = h.fakes.sms.sent.length;
    await run.getByTestId('manual-send').click();
    const got = await poll(async () => smsTo(h, mark, b.phone ?? '')[0] ?? null, "Bob's text at the fake provider", 30_000);
    expect.ok(got.body.includes('your new wardrobe arrives tomorrow'), `Send sends the words to Bob by SMS: ${JSON.stringify(got.body)}`);
    await page.waitForTimeout(800);
    expect.equal(await title(), '3 of 3', 'then the third');
    await run.getByTestId('manual-runner-done').click();
    expect.ok(await run.waitFor({ state: 'hidden', timeout: 10_000 }).then(() => true, () => false), 'the runner closes after the last');
    const settled = Object.fromEntries((await Promise.all(['done', 'skipped', 'pending'].map(async (s) => (await actions(h, expect, { status: s })).map((x) => [x.id, s] as const)))).flat());
    expect.equal({ first: settled[first.id], second: settled[second.id], third: settled[third.id] }, { first: 'done', second: 'done', third: 'done' }, 'all three are done');
  } finally {
    await closing(page);
  }
}

async function whoMay(h: Harness, expect: Expect): Promise<void> {
  await clearQueue(h, expect);
  const a = await owned(h, expect, 'Ada Lovelace');
  const made = await raw<Action>(h, expect, USER, 'conversations.manual-actions.create', { contactId: a.id, kind: 'call' }, 'queueing a call to Ada');
  await withRole(h, KIM, 'assigned', async () => {
    const seen = await actions(h, expect, {}, KIM);
    expect.ok(!seen.some((x) => x.id === made.id), 'Kim, on assigned-to-me-only, does not see the call to Sam\'s Contact');
    const tried = await rest(h, KIM).call('conversations.manual-actions.complete', { id: made.id });
    expect.equal(tried.ok ? 'done' : tried.error.code, 'not_found', 'and completing it answers not_found');
    let page: BrowserPage | undefined;
    try {
      page = await opened(h, KIM, 'conversations/manual-actions');
      expect.ok(await visible(page.getByTestId('manual-actions')), 'the page opens for Kim');
      expect.ok(await visible(page.getByTestId('manual-empty'), 10_000), `Kim's list shows no row: ${await pageText(page)}`);
    } finally {
      await closing(page);
    }
  });
  await raw(h, expect, USER, 'conversations.manual-actions.skip', { id: made.id }, 'skipping the call');
  const again = await rest(h, USER).call('conversations.manual-actions.complete', { id: made.id });
  expect.equal(again.ok ? 'done' : again.error.code, 'invalid_input', 'a skipped call cannot be completed');
  if (!again.ok) expect.ok(/already skipped/i.test(again.error.message), `saying it was already skipped: ${again.error.message}`);
  const b = await owned(h, expect, 'Bob');
  const hers = await raw<Action>(h, expect, USER, 'conversations.manual-actions.create', { contactId: b.id, kind: 'sms', message: 'Hi Bob, checking in.' }, 'queueing a text to Bob');
  await done(expect, rest(h, 'Acme Admin'), C.ContactDelete, { id: b.id }, 'moving Bob to the trash');
  const left = await actions(h, expect);
  expect.ok(!left.some((x) => x.id === hers.id), `with Bob in the trash his text is not listed: ${JSON.stringify(left.map((x) => x.contactId))}`);
  const tried = await rest(h, USER).call('conversations.manual-actions.complete', { id: hers.id });
  expect.equal(tried.ok ? 'done' : tried.error.code, 'not_found', 'and it cannot be completed');
}

export const manualActionsScreens = {
  emptyQueue,
  builderSteps,
  enrollmentQueues,
  listAndFilters,
  runner,
  whoMay,
} satisfies Record<string, (h: Harness, expect: Expect) => Promise<void>>;

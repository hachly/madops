// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { Harness } from '../src/index.ts';
import type { HarnessBrowser } from '../src/browser.ts';
import { bootPayments } from './attack-payments.ts';
import { clientTree, events, linkOf, makeDocument, ok, person, prose, read, rest, row, send, settle, template, tokenOf, typed, visitor, type Doc, type Person } from './attack-documents-fields.ts';
import { DAY, PHONE, WAIT, WIDE, agreement, everything, focused, inputs, open, progress, progressReads, small, step, waiting, type Page, type Size } from './attack-documents-signing.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await bootPayments({ engine: true, template: await acceptanceTemplate() });
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

async function adoptOffered(page: Page): Promise<void> {
  const adopt = page.getByRole('dialog', { name: 'Your signature', exact: true });
  await adopt.getByRole('button', { name: 'Use this', exact: true }).click();
  await adopt.waitFor({ state: 'hidden', timeout: WAIT });
}

describe('recipients with no fields of their own', () => {
  let doc: Doc;
  let ada: Person;
  let carol: Person;
  let dan: Person;
  beforeAll(async () => {
    const t = await template(h, { body: prose(clientTree()) });
    ada = await person(h, 'Rosalind', 'Franklin');
    carol = await person(h, 'Carol', 'Mendes');
    dan = await person(h, 'Daniel', 'Okafor');
    doc = await send(h, (await makeDocument(h, t.id, [{ contactId: ada.id, as: 'Client' }, { contactId: carol.id, role: 'approver' }, { contactId: dan.id }])).id);
    expect(doc.recipients.map((r) => [r.role, r.as])).toEqual([
      ['signer', 'Client'],
      ['approver', null],
      ['signer', null],
    ]);
  }, 5 * 60_000);

  it('regression: at 375px the approver with no field gets an Approve step (0 of 1), adopts a signature, Finish shows it with Agree and approve, and the done panel says Approved and who is still to sign by role only', async () => {
    const page = await open(browser, linkOf(doc, carol.id), PHONE);
    const seen: Record<string, unknown> = {
      progress: (await progress(page)).text,
      approve: await step(page, 'Approve').isVisible(),
      fields: await inputs(page),
      small: await small([['Approve', step(page, 'Approve')]]),
    };
    await step(page, 'Approve').click();
    await adoptOffered(page);
    seen['done'] = (await progressReads(page, 'All done. Finish to approve.')).text;
    await step(page, 'Finish').click();
    const finish = page.getByRole('dialog', { name: 'Finish signing', exact: true });
    await finish.waitFor({ timeout: WAIT });
    seen['dialog'] = {
      review: await finish.getByTestId('signing-review').count(),
      mark: (await finish.getByText(carol.name, { exact: true }).count()) === 1,
      consent: (await finish.getByText(/By approving, you agree/).count()) === 1,
    };
    await finish.getByRole('button', { name: 'Agree and approve', exact: true }).click();
    await page.getByTestId('signed-notice').waitFor({ timeout: WAIT });
    const all = await everything(page);
    seen['after'] = {
      title: (await page.getByRole('heading', { name: 'Approved', exact: true }).count()) === 1,
      waiting: await waiting(page),
      leaks: [ada.name, ada.email, dan.name, dan.email, 'Franklin', 'Okafor'].filter((w) => all.toLowerCase().includes(w.toLowerCase())),
    };
    expect(seen, await page.locator('body').ariaSnapshot()).toEqual({
      progress: '0 of 1 required done',
      approve: true,
      fields: 0,
      small: [],
      done: 'All done. Finish to approve.',
      dialog: { review: 0, mark: true, consent: true },
      after: { title: true, waiting: ['Client', 'Another signer'], leaks: [] },
    });
    expect((await row(h, doc.id, carol.id)).status).toBe('signed');
    expect(await events(h, doc.id)).toContain('approved');
  }, 4 * 60_000);

  it('regression: at 1280px a signer with no field gets a Sign step, and Agree and sign signs', async () => {
    const page = await open(browser, linkOf(doc, dan.id), WIDE);
    const seen: Record<string, unknown> = { progress: (await progress(page)).text };
    await step(page, 'Sign').click();
    await adoptOffered(page);
    seen['done'] = (await progressReads(page, 'All done. Finish to sign.')).text;
    await step(page, 'Finish').click();
    await page.getByRole('dialog', { name: 'Finish signing', exact: true }).getByRole('button', { name: 'Agree and sign', exact: true }).click();
    await page.getByTestId('signed-notice').waitFor({ timeout: WAIT });
    seen['title'] = (await page.getByRole('heading', { name: 'Signed', exact: true }).count()) === 1;
    seen['waiting'] = await waiting(page);
    expect(seen).toEqual({ progress: '0 of 1 required done', done: 'All done. Finish to sign.', title: true, waiting: ['Client'] });
    expect((await row(h, doc.id, dan.id)).status).toBe('signed');
  }, 3 * 60_000);
});

describe('declining from More options', () => {
  it('regression: at 375px, More options offers Download PDF and Decline; Decline asks why, Decline document waits for a reason, and once declined the page says so with no step or menu, and the reason is kept', async () => {
    const t = await template(h, { body: prose(clientTree()) });
    const ada = await person(h, 'Joan', 'Clarke');
    const doc = await send(h, (await makeDocument(h, t.id, [{ contactId: ada.id }])).id);
    const page = await open(browser, linkOf(doc, ada.id), PHONE);
    await page.getByRole('button', { name: 'More options', exact: true }).click();
    const menu = page.getByRole('menu');
    await menu.waitFor({ timeout: WAIT });
    const seen: Record<string, unknown> = { items: (await menu.getByRole('menuitem').allInnerTexts()).map((w) => w.trim()) };
    await menu.getByRole('menuitem', { name: 'Decline', exact: true }).click();
    const why = page.getByRole('textbox', { name: 'Reason', exact: true });
    await why.waitFor({ timeout: WAIT });
    const confirm = page.getByRole('button', { name: 'Decline document', exact: true });
    seen['before'] = { focused: (await focused(page)).tag, disabled: await confirm.isDisabled() };
    const reason = 'We chose another supplier for this project.';
    await why.fill(reason);
    await confirm.click();
    await page.getByText('Declined', { exact: true }).first().waitFor({ timeout: WAIT });
    seen['after'] = {
      title: (await page.getByText('Declined', { exact: true }).count()) >= 1,
      step: (await page.getByTestId('signing-next').count()) + (await page.getByTestId('signing-finish').count()),
      more: await page.getByRole('button', { name: 'More options', exact: true }).count(),
      inputs: await inputs(page),
    };
    expect(seen, await page.locator('body').ariaSnapshot()).toEqual({ items: ['Download PDF', 'Decline'], before: { focused: 'textarea', disabled: true }, after: { title: true, step: 0, more: 0, inputs: 0 } });
    const r = await row(h, doc.id, ada.id);
    expect([r.status, r.decline_reason, (await read(h, doc.id)).status]).toEqual(['declined', reason, 'declined']);
  }, 3 * 60_000);

  it('regression: at 375px the More options menu items (Download PDF, Decline) are 44px tap targets, as every other control on the page', async () => {
    const t = await template(h, { body: prose(clientTree()) });
    const ada = await person(h, 'Mavis', 'Batey');
    const doc = await send(h, (await makeDocument(h, t.id, [{ contactId: ada.id }])).id);
    const page = await open(browser, linkOf(doc, ada.id), PHONE);
    await page.getByRole('button', { name: 'More options', exact: true }).click();
    const menu = page.getByRole('menu');
    await menu.waitFor({ timeout: WAIT });
    expect(await menu.getByRole('menuitem').count(), 'guard: the menu has its two items').toBe(2);
    expect(await small([['Download PDF', menu.getByRole('menuitem', { name: 'Download PDF', exact: true })], ['Decline', menu.getByRole('menuitem', { name: 'Decline', exact: true })]])).toEqual([]);
  }, 3 * 60_000);
});

describe("another recipient's values before they sign", () => {
  it("regression: at 1280px, with both signing at once, what Bob typed but has not signed never reaches Ada's page (its HTML, words, or the answer it opened with), nor his name or email; once he signs, his value shows there", async () => {
    const { doc, ada, bob } = await agreement(h, { ada: ['Barbara', 'Liskov'], bob: ['Edsger', 'Dijkstra'] }, true);
    const bobPage = await open(browser, linkOf(doc, bob.id), WIDE);
    const title = 'Head of Structured Programming';
    await bobPage.getByRole('textbox', { name: 'Signed for the business by (required)', exact: true }).fill(title);
    await bobPage.getByRole('button', { name: 'Signature (required)', exact: true }).click();
    await adoptOffered(bobPage);
    const adaPage = await browser.page({ host: new URL(linkOf(doc, ada.id)).host });
    await adaPage.setViewportSize(WIDE);
    const answer = adaPage
      .waitForResponse((res) => res.url().includes('payments/documents/open'), { timeout: WAIT })
      .then((res) => res.text())
      .catch((e: unknown) => `no answer seen: ${String(e)}`);
    await adaPage.goto(linkOf(doc, ada.id));
    await adaPage.getByTestId('signing-header').waitFor({ timeout: WAIT });
    const opened = await answer;
    const words = [title, 'Edsger', 'Dijkstra', bob.email];
    const all = await everything(adaPage);
    const seen = {
      page: words.filter((w) => all.toLowerCase().includes(w.toLowerCase())),
      answer: words.filter((w) => opened.toLowerCase().includes(w.toLowerCase())),
      answered: !opened.startsWith('no answer seen'),
      placeholder: (await adaPage.getByText('Waiting for Business', { exact: true }).count()) >= 1,
    };
    expect(seen, opened.slice(0, 400)).toEqual({ page: [], answer: [], answered: true, placeholder: true });
    ok(await visitor(h).call('payments.documents.sign', { token: tokenOf(linkOf(doc, bob.id)), signature: typed(bob.name), values: { 'biz-title': title } }), 'Bob signing');
    await adaPage.reload();
    await adaPage.getByTestId('signing-header').waitFor({ timeout: WAIT });
    expect(await adaPage.getByText(title, { exact: true }).count(), 'guard: a signed value shows').toBe(1);
  }, 4 * 60_000);
});

describe('a link that can no longer be signed', () => {
  async function closedPage(link: string, size: Size) {
    const page = await open(browser, link, size);
    return {
      page,
      seen: {
        inputs: await inputs(page),
        signHere: (await page.getByRole('button', { name: /\(required\)/ }).count()) + (await page.getByText('Sign here', { exact: true }).count()),
        step: (await page.getByTestId('signing-next').count()) + (await page.getByTestId('signing-finish').count()),
        more: await page.getByRole('button', { name: 'More options', exact: true }).count(),
        progress: await page.getByRole('progressbar').count(),
      },
    };
  }
  const none = { inputs: 0, signHere: 0, step: 0, more: 0, progress: 0 };

  it('regression: at 375px a withdrawn link says Acme withdrew it, with the reason, and shows no fields, step, menu or progress', async () => {
    const t = await template(h, { body: prose(clientTree()) });
    const ada = await person(h, 'Frances', 'Allen');
    const doc = await send(h, (await makeDocument(h, t.id, [{ contactId: ada.id }])).id);
    const reason = 'The scope changed; a new proposal follows this week.';
    ok(await rest(h).call('payments.documents.withdraw', { id: doc.id, reason }), 'the Owner withdrawing it');
    const { page, seen } = await closedPage(linkOf(doc, ada.id), PHONE);
    const words = await page.locator('body').innerText();
    expect({ ...seen, notice: words.includes('Acme withdrew this document'), reason: words.includes(reason) }, await page.locator('body').ariaSnapshot()).toEqual({ ...none, notice: true, reason: true });
  }, 3 * 60_000);

  it('regression: at 1280px a link past its last day says it expired and shows no fields, step, menu or progress', async () => {
    const t = await template(h, { body: prose(clientTree()) });
    const ada = await person(h, 'Jean', 'Bartik');
    const tomorrow = new Date(h.clock.now() + DAY).toISOString().slice(0, 10);
    const made = ok<Doc>(await rest(h).call('payments.documents.create', { templateId: t.id, contactId: ada.id, expiresOn: tomorrow }), 'making a document with a last day');
    const doc = await send(h, made.id);
    await h.clock.advance(3 * DAY);
    await settle(h);
    expect((await read(h, doc.id)).status, 'guard: it reads expired').toBe('expired');
    const { page, seen } = await closedPage(linkOf(doc, ada.id), WIDE);
    const words = await page.locator('body').innerText();
    expect({ ...seen, notice: /This document expired on .+/.test(words) }, await page.locator('body').ariaSnapshot()).toEqual({ ...none, notice: true });
  }, 3 * 60_000);
});

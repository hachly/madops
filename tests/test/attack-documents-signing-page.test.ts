// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { Harness } from '../src/index.ts';
import type { HarnessBrowser } from '../src/browser.ts';
import { bootPayments } from './attack-payments.ts';
import { linkOf, once, row, settle, type Doc, type Person } from './attack-documents-fields.ts';
import { BUSINESS, PHONE, WAIT, WIDE, agreement, current, everything, focused, inputs, marker, onField, open as openWith, progress, progressReads, review, small, step, tabTo, waiting, type Size, type Win } from './attack-documents-signing.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await bootPayments({ engine: true, template: await acceptanceTemplate() });
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const open = (link: string, size: Size) => openWith(browser, link, size);

for (const size of [PHONE, WIDE]) {
  const wide = size.width >= 1280;
  describe(`at ${size.width}px: the two-signer agreement, Ada (Client) then Bob (Business)`, () => {
    let doc: Doc;
    let ada: Person;
    let bob: Person;
    let title: string;
    const names = wide ? { ada: ['Margaret', 'Hamilton'] as [string, string], bob: ['Grace', 'Hopper'] as [string, string] } : { ada: ['Ada', 'Lovelace'] as [string, string], bob: ['Charles', 'Babbage'] as [string, string] };
    const company = wide ? 'Hamilton Flight Software Ltd' : 'Lovelace Analytical Ltd';
    beforeAll(async () => {
      ({ doc, ada, bob, title } = await agreement(h, names));
    }, 5 * 60_000);

    it(`regression: the header says who sends it, the title, 0 of 5 required done and Start; the own fields are named required with an asterisk and aria-required, the Business's are not inputs${wide ? '; the margin flag says Start on screen' : '; every control is a 44px tap target'}`, async () => {
      const page = await open(linkOf(doc, ada.id), size);
      const header = page.getByTestId('signing-header');
      const seen = {
        from: (await header.getByText(`From ${BUSINESS}`, { exact: true }).count()) === 1,
        title: (await header.getByRole('heading', { level: 1, name: title, exact: true }).count()) === 1,
        progress: await progress(page),
        start: await step(page, 'Start').isVisible(),
        later: (await step(page, 'Next field').count()) + (await step(page, 'Finish').count()),
        more: await header.getByRole('button', { name: 'More options', exact: true }).isVisible(),
        required: {
          company: await page.getByRole('textbox', { name: 'Company name (required)', exact: true }).getAttribute('aria-required'),
          plan: await page.getByRole('combobox', { name: 'Plan (required)', exact: true }).getAttribute('aria-required'),
          terms: await page.getByRole('checkbox', { name: 'I accept the terms (required)', exact: true }).getAttribute('aria-required'),
          notes: await page.getByRole('textbox', { name: 'Notes', exact: true }).getAttribute('aria-required'),
          signature: await page.getByRole('button', { name: 'Signature (required)', exact: true }).count(),
          initials: await page.getByRole('button', { name: 'Initials (required)', exact: true }).count(),
        },
        stars: await page.evaluate((ids) => {
          const doc = (globalThis as unknown as Win).document;
          return Object.fromEntries(
            ids.map((id) => {
              const el = doc.querySelector(`[data-field-id="${id}"]`);
              const own = el !== null && ['fill-signature', 'fill-initials', 'fill-checkbox'].includes(el.getAttribute('data-testid') ?? '');
              const box = el === null ? null : own ? el : el.parentElement;
              return [id, box !== null && /\*/.test(box.textContent ?? '')];
            }),
          );
        }, ['company', 'plan', 'terms', 'notes', 'client-sign', 'client-initials']),
        business: {
          inputs: (await page.getByRole('textbox', { name: /Signed for the business/ }).count()) + (await page.locator('[data-field-id="biz-title"], [data-field-id="biz-sign"]').count()),
          shown: (await page.getByText('Waiting for Business', { exact: true }).count()) === 1,
          signatureBox: await page.locator('[data-testid="other-field"][aria-label="Signature"]:not([data-waiting])').count(),
        },
        marker: await marker(page),
        small: wide
          ? []
          : await small([
              ['Start', step(page, 'Start')],
              ['More options', header.getByRole('button', { name: 'More options', exact: true })],
              ['Company name', page.getByRole('textbox', { name: 'Company name (required)', exact: true })],
              ['Plan', page.getByRole('combobox', { name: 'Plan (required)', exact: true })],
              ['I accept the terms', page.locator('[data-field-id="terms"]')],
              ['Notes', page.getByRole('textbox', { name: 'Notes', exact: true })],
              ['Signature', page.getByRole('button', { name: 'Signature (required)', exact: true })],
              ['Initials', page.getByRole('button', { name: 'Initials (required)', exact: true })],
            ]),
      };
      expect(seen, await page.locator('body').ariaSnapshot()).toEqual({
        from: true,
        title: true,
        progress: { text: '0 of 5 required done', now: '0', max: '5', valuetext: '0 of 5 required done' },
        start: true,
        later: 0,
        more: true,
        required: { company: 'true', plan: 'true', terms: 'true', notes: null, signature: 1, initials: 1 },
        stars: { company: true, plan: true, terms: true, notes: false, 'client-sign': true, 'client-initials': true },
        business: { inputs: 0, shown: true, signatureBox: 1 },
        marker: wide ? { shown: true, words: 'Start', onScreen: true } : { shown: false, words: '', onScreen: false },
        small: [],
      });
    }, 3 * 60_000);

    it(`regression: Ada goes through her fields: Start focuses Company name ringed and on screen, Enter goes to Plan, Tab to the terms, Enter to the header's step, the signature is adopted on the way, the progress counting 1, 2, 3 then all done; Finish lists exactly her 7 fields with what each holds, Notes left blank with Fill in; Agree and sign signs`, async () => {
      const page = await open(linkOf(doc, ada.id), size);
      const trail: Record<string, unknown> = {};
      await step(page, 'Start').click();
      trail['start'] = { focus: (await focused(page)).field, current: await current(page), on: await onField(page, 'company'), marker: (await marker(page)).words, step: await step(page, 'Next field').isVisible() };
      await page.keyboard.type(company);
      trail['typed'] = (await progressReads(page, '1 of 5 required done')).text;
      await page.keyboard.press('Enter');
      trail['enter'] = { focus: (await focused(page)).field, current: await current(page), on: await onField(page, 'plan') };
      if (wide) {
        await page.keyboard.press('Enter');
        await page.getByRole('option', { name: 'Pro', exact: true }).waitFor({ timeout: WAIT });
        await page.waitForFunction("document.activeElement?.getAttribute('role') === 'option'", undefined, { timeout: WAIT });
        for (let i = 0; i < 4 && (await focused(page)).name !== 'Pro'; i++) {
          const from = (await focused(page)).name;
          await page.keyboard.press('ArrowDown');
          await page.waitForFunction(`(document.activeElement?.textContent ?? '').trim() !== ${JSON.stringify(from)}`, undefined, { timeout: WAIT });
        }
        await page.keyboard.press('Enter');
      } else {
        await page.getByRole('combobox', { name: 'Plan (required)', exact: true }).click();
        await page.getByRole('option', { name: 'Pro', exact: true }).click();
      }
      trail['plan'] = { progress: (await progressReads(page, '2 of 5 required done')).text, value: (await page.getByRole('combobox', { name: 'Plan (required)', exact: true }).innerText()).trim(), focus: (await focused(page)).field };
      await page.keyboard.press('Tab');
      trail['tab'] = { focus: (await focused(page)).field, current: await current(page) };
      await page.keyboard.press('Space');
      trail['ticked'] = (await progressReads(page, '3 of 5 required done')).text;
      await page.keyboard.press('Enter');
      trail['toHeader'] = (await focused(page)).name;
      await page.keyboard.press('Enter');
      const adopt = page.getByRole('dialog', { name: 'Your signature', exact: true });
      await adopt.waitFor({ timeout: WAIT });
      trail['adopt'] = {
        current: await current(page),
        marker: wide ? (await marker(page)).words : '',
        placeholder: await adopt.getByRole('textbox', { name: 'Your full name', exact: true }).getAttribute('placeholder'),
        focus: (await focused(page)).tag,
      };
      await page.keyboard.press('Enter');
      await adopt.waitFor({ state: 'hidden', timeout: WAIT });
      trail['adopted'] = {
        progress: await progressReads(page, 'All done. Finish to sign.'),
        focus: (await focused(page)).name,
        signature: (await page.locator('[data-field-id="client-sign"]').innerText()).trim(),
        initials: (await page.locator('[data-field-id="client-initials"]').innerText()).trim(),
      };
      await page.keyboard.press('Enter');
      const finish = page.getByRole('dialog', { name: 'Finish signing', exact: true });
      await finish.waitFor({ timeout: WAIT });
      const date = (await page.getByTestId('fill-date').innerText()).trim();
      trail['review'] = await review(page);
      trail['consent'] = (await finish.getByText(/By selecting Agree and sign, you agree to sign this document electronically/).count()) === 1;
      if (!wide) trail['dialogSmall'] = await small([['Fill in', finish.getByRole('button', { name: 'Fill in', exact: true })], ['Cancel', finish.getByRole('button', { name: 'Cancel', exact: true })], ['Agree and sign', finish.getByRole('button', { name: 'Agree and sign', exact: true })]]);
      await finish.getByRole('button', { name: 'Agree and sign', exact: true }).click();
      await page.getByTestId('signed-notice').waitFor({ timeout: WAIT });
      const expectedOn = { ringed: true, onScreen: true };
      const strip = (o: { ringed: boolean; onScreen: boolean }) => ({ ringed: o.ringed, onScreen: o.onScreen });
      const why = JSON.stringify(trail, null, 1);
      for (const k of ['start', 'enter'] as const) (trail[k] as { on: unknown }).on = strip((trail[k] as { on: { ringed: boolean; onScreen: boolean } }).on);
      expect(trail, why).toEqual({
        start: { focus: 'company', current: ['company'], on: expectedOn, marker: wide ? 'Fill in' : '', step: true },
        typed: '1 of 5 required done',
        enter: { focus: 'plan', current: ['plan'], on: expectedOn },
        plan: { progress: '2 of 5 required done', value: 'Pro', focus: 'plan' },
        tab: { focus: 'terms', current: ['terms'] },
        ticked: '3 of 5 required done',
        toHeader: 'Next field',
        adopt: { current: ['client-sign'], marker: wide ? 'Sign' : '', placeholder: `${ada.name}`, focus: 'input' },
        adopted: { progress: { text: 'All done. Finish to sign.', now: '5', max: '5', valuetext: 'All done. Finish to sign.' }, focus: 'Finish', signature: ada.name, initials: ada.name.split(' ').map((w) => w[0]).join('') },
        review: [
          { label: 'Company name', shown: company, fillIn: false },
          { label: 'Plan', shown: 'Pro', fillIn: false },
          { label: 'I accept the terms', shown: 'Ticked', fillIn: false },
          { label: 'Notes', shown: 'Left blank', fillIn: true },
          { label: 'Signature', shown: ada.name, fillIn: false },
          { label: 'Initials', shown: ada.name.split(' ').map((w) => w[0]).join(''), fillIn: false },
          { label: 'Date signed', shown: date, fillIn: false },
        ],
        consent: true,
        ...(wide ? {} : { dialogSmall: [] }),
      });
      const r = await row(h, doc.id, ada.id);
      expect(r.status).toBe('signed');
      expect(r.fills).toMatchObject({ company: { text: company }, plan: { text: 'Pro' }, terms: { checked: true }, 'client-sign': { text: ada.name } });
      expect(Object.keys(r.fills ?? {}), 'Notes left blank is not kept').not.toContain('notes');
    }, 4 * 60_000);

    it("regression: once Ada signed, the done panel says Signed and that the Business is still to sign, by role only: nothing on the page names Bob or his email; the document stays readable with her values, and the header has no step, no progress and no menu", async () => {
      const page = await open(linkOf(doc, ada.id), size);
      await page.getByTestId('signed-notice').waitFor({ timeout: WAIT });
      const all = await everything(page);
      const [first, last] = names.bob;
      const seen = {
        title: (await page.getByRole('heading', { name: 'Signed', exact: true }).count()) === 1,
        waiting: await waiting(page),
        stillToSign: (await page.getByRole('heading', { name: 'Still to sign', exact: true }).count()) === 1,
        leaks: [first, last, bob.email, bob.name].filter((w) => all.toLowerCase().includes(w.toLowerCase())),
        readable: (await page.getByRole('article', { name: title, exact: true }).getByText(company, { exact: true }).count()) === 1,
        step: (await step(page, 'Start').count()) + (await step(page, 'Next field').count()) + (await step(page, 'Finish').count()),
        progress: await page.getByRole('progressbar').count(),
        more: await page.getByRole('button', { name: 'More options', exact: true }).count(),
        inputs: await inputs(page),
      };
      expect(seen, await page.locator('body').ariaSnapshot()).toEqual({ title: true, waiting: ['Business'], stillToSign: true, leaks: [], readable: true, step: 0, progress: 0, more: 0, inputs: 0 });
    }, 3 * 60_000);

    it("regression: Bob signs his part by keyboard alone: Tab to Start, type, Enter to the header, Enter adopts his signature, Enter on Finish, the review lists exactly his 2 fields, Tab to Agree and sign; then Ada's page offers Download the signed copy, which saves the PDF", async () => {
      await settle(h);
      const page = await open(linkOf(doc, bob.id), size);
      const trail: Record<string, unknown> = {};
      trail['adaValues'] = (await page.getByText(company, { exact: true }).count()) === 1;
      trail['progress'] = (await progress(page)).text;
      await tabTo(page, 'Start');
      await page.keyboard.press('Enter');
      trail['start'] = { focus: (await focused(page)).field, current: await current(page) };
      await page.keyboard.type('Director of Operations');
      trail['typed'] = (await progressReads(page, '1 of 2 required done')).text;
      await page.keyboard.press('Enter');
      trail['toHeader'] = (await focused(page)).name;
      await page.keyboard.press('Enter');
      const adopt = page.getByRole('dialog', { name: 'Your signature', exact: true });
      await adopt.waitFor({ timeout: WAIT });
      await page.keyboard.press('Enter');
      await adopt.waitFor({ state: 'hidden', timeout: WAIT });
      trail['adopted'] = { progress: (await progressReads(page, 'All done. Finish to sign.')).text, focus: (await focused(page)).name };
      await page.keyboard.press('Enter');
      const finish = page.getByRole('dialog', { name: 'Finish signing', exact: true });
      await finish.waitFor({ timeout: WAIT });
      trail['review'] = (await review(page)).map((r) => [r.label, r.shown]);
      await tabTo(page, 'Agree and sign');
      await page.keyboard.press('Enter');
      await page.getByTestId('signed-notice').waitFor({ timeout: WAIT });
      trail['done'] = {
        title: (await page.getByRole('heading', { name: 'Signed', exact: true }).count()) === 1,
        waiting: await page.getByTestId('signed-waiting').count(),
        everyone: (await page.getByText(/Everyone has signed/).count()) === 1,
      };
      expect(trail, JSON.stringify(trail)).toEqual({
        adaValues: true,
        progress: '0 of 2 required done',
        start: { focus: 'biz-title', current: ['biz-title'] },
        typed: '1 of 2 required done',
        toHeader: 'Next field',
        adopted: { progress: 'All done. Finish to sign.', focus: 'Finish' },
        review: [
          ['Signed for the business by', 'Director of Operations'],
          ['Signature', bob.name],
        ],
        done: { title: true, waiting: 0, everyone: true },
      });
      await once(h, doc.id, (d) => d.status === 'completed', 'the agreement to complete');
      const adaPage = await open(linkOf(doc, ada.id), size);
      const download = adaPage.getByRole('button', { name: 'Download signed copy', exact: true });
      await download.waitFor({ timeout: WAIT });
      const [saved] = await Promise.all([adaPage.waitForEvent('download', { timeout: WAIT }), download.click()]);
      expect({
        heading: (await adaPage.getByRole('heading', { name: 'Signed by everyone', exact: true }).count()) === 1,
        file: saved.suggestedFilename(),
        headerPdf: await adaPage.getByTestId('signing-header').getByRole('button', { name: 'Download PDF', exact: true }).count(),
      }).toEqual({ heading: true, file: `${title}.pdf`, headerPdf: 0 });
    }, 5 * 60_000);
  });
}


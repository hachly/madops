// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import {
  ADMIN, OWNER, USER, W, ada, call, done, enrol, forbidden, key, live, manual, mentions, passTo, refused, rest, settle, sms, stepLog,
} from '../_support/workflows.ts';
import { readyToText } from './helpers-actions-a.ts';
import { PARIS, nextLocal } from './helpers-clock.ts';
import type { In } from '../contracts/shared.ts';
import { SENDER_TOOLS, sender, texted, textsTo } from './helpers-run.ts';

type Window = In<typeof W.SendWindowsUpdate>;

async function marketing(h: Harness, expect: Expect, who = ADMIN, subAccount: string | null = 'Acme') {
  const all = await done(expect, rest(h, who, subAccount), W.SendWindowsGet, {}, 'reading the send windows');
  return all.windows.find((w) => w.purpose === 'marketing');
}

async function keeping<T>(h: Harness, expect: Expect, fn: () => Promise<T>, who = ADMIN, subAccount: string | null = 'Acme'): Promise<T> {
  const before = await marketing(h, expect, who, subAccount);
  try {
    return await fn();
  } finally {
    const back: Window = { purpose: 'marketing', window: before?.window ?? null, ...(subAccount === null ? { lock: before?.lockedByAccount ?? false } : {}) };
    await call(rest(h, who, subAccount), W.SendWindowsUpdate, back);
  }
}

function localIn(timeZone: string, hours: number): string {
  return new Intl.DateTimeFormat('en-GB', { timeZone, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).format(new Date(Date.now() + hours * 3_600_000));
}

export const uses: BindingFile['uses'] = {
  'workflows.send-window.ac4': ['workflows.create', 'workflows.publish', 'workflows.enrol', 'contacts.create', ...SENDER_TOOLS],
  'workflows.send-window.ac1': ['workflows.create', 'workflows.publish', 'workflows.enrol', 'workflows.enrollments.get', 'contacts.create', 'consent.record', ...SENDER_TOOLS],
};

export default {
  'workflows.send-window.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect, { timeZone: PARIS });
    const from = (await readyToText(h, expect, a)).id;
    await keeping(h, expect, async () => {
      await done(expect, rest(h, ADMIN), W.SendWindowsUpdate, { purpose: 'marketing', window: { opens: '09:00', closes: '20:00' } }, 'the marketing window is 9:00 to 20:00');
      const smsId = key('sms');
      const wf = await live(h, expect, 'Evening offer', manual([sms('Our offer ends soon', from, smsId)]));
      await passTo(h, nextLocal(h, null, '22:00', PARIS));
      const mark = h.fakes.sms.sent.length;
      const started = await enrol(h, expect, wf.id, a.id);
      const held = await settle(h, expect, started.id, undefined, 'Ada at the SMS at 22:00');
      expect.equal(held.waitingOn?.kind, 'send-window', `the SMS waits, got ${JSON.stringify({ status: held.status, waitingOn: held.waitingOn, log: held.log.map((l) => [l.outcome, l.reason]) })}`);
      expect.equal(textsTo(h, a.phone ?? '', mark).length, 0, 'nothing is sent at 22:00');
      const nine = nextLocal(h, null, '09:00', PARIS);
      await passTo(h, nine - 60_000);
      expect.equal(textsTo(h, a.phone ?? '', mark).length, 0, 'nothing is sent before 9:00');
      await passTo(h, nine + 1_000);
      expect.equal((await texted(h, a.phone ?? '', mark, 1, 20_000)).length, 1, 'it sends at 9:00 Paris time the next day');
      const after = await settle(h, expect, started.id, (x) => x.status !== 'active', 'the Enrollment after the send');
      const waited = after.log.filter((l) => l.stepId === smsId).map((l) => `${l.outcome} ${l.reason ?? ''}`).join(' | ').toLowerCase();
      expect.ok(waited.includes('window'), `her log says it waited for the send window, got ${waited}`);
      expect.equal(stepLog(expect, after, smsId, 'the SMS step').outcome, 'done', 'the SMS step is done');
    });
  },
  'workflows.send-window.ac2': async ({ h, expect }) => {
    await keeping(h, expect, async () => {
      await done(expect, rest(h, ADMIN), W.SendWindowsUpdate, { purpose: 'marketing', window: { opens: '09:00', closes: '20:00' } }, 'the Admin sets 9:00 to 20:00');
      for (const d of h.as(USER, { subAccount: 'Acme' }).drivers) {
        forbidden(expect, await call(d, W.SendWindowsUpdate, { purpose: 'marketing', window: { opens: '07:00', closes: '22:00' } }), `a User changes it over ${d.surface}`);
      }
      expect.equal((await marketing(h, expect))?.window, { opens: '09:00', closes: '20:00' }, 'the window is unchanged');
    });
  },
  'workflows.send-window.ac3': async ({ h, expect }) => {
    await keeping(h, expect, async () => {
      await done(expect, rest(h, ADMIN), W.SendWindowsUpdate, { purpose: 'marketing', window: { opens: '09:00', closes: '20:00' } }, 'the Admin sets 9:00 to 20:00');
      refused(expect, await call(rest(h, ADMIN), W.SendWindowsUpdate, { purpose: 'marketing', window: { opens: '20:00', closes: '09:00' } }), 'invalid_input', 'a window that ends before it starts', 'window');
      const browser = await h.browser();
      const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
      await page.goto(browser.path('Acme', 'settings/send-windows'));
      const card = page.locator('[data-testid="send-window"][data-purpose="marketing"]');
      await card.getByTestId('send-window-opens').fill('20:00', { timeout: 20_000 });
      await card.getByTestId('send-window-closes').fill('09:00');
      await card.getByTestId('send-window-save').click();
      const alert = card.getByRole('alert');
      expect.ok(await alert.waitFor({ state: 'visible', timeout: 20_000 }).then(() => true, () => false), 'the refusal shows under the window fields on the web');
      expect.equal((await marketing(h, expect))?.window, { opens: '09:00', closes: '20:00' }, 'nothing changes');
    });
  },
  'workflows.send-window.ac4': async ({ h, expect }) => {
    const from = await sender(h, expect);
    await keeping(h, expect, async () => {
      const opens = localIn('America/New_York', 3);
      const closes = localIn('America/New_York', 3 + 1 / 60);
      await done(expect, rest(h, ADMIN), W.SendWindowsUpdate, { purpose: 'marketing', window: { opens, closes } }, 'the marketing window shuts out now');
      const wf = await live(h, expect, 'Appointment reminder', manual([sms('See you tomorrow', from)]), { type: 'informational:reminders' });
      const a = await ada(h, expect);
      const mark = h.fakes.sms.sent.length;
      await done(expect, rest(h, USER), W.Enrol, { workflowId: wf.id, recordIds: [a.id] }, 'Ada reaches her reminder');
      const sent = await texted(h, a.phone ?? '', mark, 1, 20_000);
      expect.equal(sent.length, 1, 'the informational reminder sends at once, outside the marketing window');
    });
  },
  'workflows.send-window.ac5': async ({ h, expect }) => {
    await keeping(
      h,
      expect,
      async () => {
        await done(expect, rest(h, OWNER, null), W.SendWindowsUpdate, { purpose: 'marketing', window: { opens: '09:00', closes: '20:00' }, lock: true }, 'Harbor sets and locks the marketing window');
        const message = refused(expect, await call(rest(h, ADMIN), W.SendWindowsUpdate, { purpose: 'marketing', window: { opens: '08:00', closes: '21:00' } }), 'forbidden', "Acme's Admin changes it");
        mentions(expect, message, ['Account'], 'the error says the Account set it and does not allow changes');
        expect.equal((await marketing(h, expect))?.lockedByAccount, true, "Acme's window stays locked");
        const browser = await h.browser();
        const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
        await page.goto(browser.path('Acme', 'settings/send-windows'));
        const card = page.locator('[data-testid="send-window"][data-purpose="marketing"]');
        await card.waitFor({ state: 'visible', timeout: 20_000 });
        expect.equal([await card.getByTestId('send-window-opens').isDisabled(), await card.getByTestId('send-window-closes').isDisabled()], [true, true], 'its times cannot be changed there');
      },
      OWNER,
      null,
    );
  },
} satisfies Bindings;

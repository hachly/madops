// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import * as WA from '../contracts/wallet.ts';
import { attention, attentionLacks } from '../_support/money.ts';
import { P } from '../_support/platform.ts';
import { ident } from '../_support/steps.ts';
import { withEmptyWallet } from '../_support/wallet.ts';
import {
  ADMIN, KIM, USER, VIEW_ONLY, W, ada, entries, userId, call, done, forbidden, key, live, manual, many, poll, problems, rest, run, settle,
  sms, stuck, wait, withRole, type Enrollment,
} from '../_support/workflows.ts';
import { SENDER_TOOLS, refuseSms, sender, textsTo } from './helpers-run.ts';

const RUN = ['workflows.create', 'workflows.publish', 'workflows.enrol', 'workflows.enrollments.get', 'contacts.create'] as const;

async function walletProblem<T>(h: Harness, expect: Expect, n: number, fn: (workflowId: string, stepId: string, ids: string[]) => Promise<T>): Promise<T> {
  const from = await sender(h, expect);
  const stepId = key('sms');
  const wf = await live(h, expect, `Welcome series ${key('n')}`, manual([sms('Your first tip', from, stepId)]));
  const ids = await many(h, expect, n, (i) => ({ phone: ident(h, `+1202555${String(3000 + i)}`) }));
  return withEmptyWallet(h, () => fn(wf.id, stepId, ids));
}

const topUp = (h: Harness, expect: Expect) => done(expect, rest(h, 'Owner of Harbor', null), WA.TopUpCreate, { amount: { amountMicros: 100_000_000, currency: 'USD' } }, 'the Owner tops up the Wallet');

export const uses: BindingFile['uses'] = {
  'workflows.errors.ac2': [...RUN, ...SENDER_TOOLS],
  'workflows.errors.ac3': [...RUN],
  'workflows.errors.ac4': [...RUN, 'needs-attention.list', ...SENDER_TOOLS],
  'workflows.errors.ac7': [...RUN, 'contacts.import.start', 'contacts.import.get', ...SENDER_TOOLS],
  'workflows.errors.ac5': [...RUN, 'wallet.topups.create', ...SENDER_TOOLS],
  'workflows.errors.ac1': [...RUN, 'needs-attention.list', 'wallet.topups.create', ...SENDER_TOOLS],
  'workflows.errors.ac6': [...RUN, 'workflows.failure-notifications.set', 'notifications.list', ...SENDER_TOOLS],
};

async function failureNotices(h: Harness, expect: Expect, who: string, name: string) {
  const list = await done(expect, rest(h, who), P.NotificationList, { limit: 200 }, `reading ${who}'s Notifications`);
  return list.notifications.filter((n) => `${n.title} ${n.body}`.includes(name));
}


export default {
  'workflows.errors.ac6': async ({ h, expect }) => {
    const from = await sender(h, expect);
    const name = `Welcome series ${key('n')}`;
    const stepId = key('sms');
    const wf = await live(h, expect, name, manual([{ ...sms('Your first tip', from, stepId), name: 'First tip' }]));
    await done(expect, rest(h, KIM), W.FailureNotificationsSet, { id: wf.id, notify: true }, `Kim chooses a Notification when ${name} has a failing step`);
    const [noPhone] = await many(h, expect, 1);
    const e = await run(h, expect, wf.id, noPhone ?? '', {}, (x) => x.log.some((l) => l.stepId === stepId));
    expect.ok(e.log.some((l) => l.stepId === stepId && (l.outcome === 'skipped' || l.outcome === 'failed')), `the SMS step fails: ${JSON.stringify(e.log)}`);
    const kim = await poll(async () => {
      const found = await failureNotices(h, expect, KIM, name);
      return found.length > 0 ? found : null;
    }, `a Notification to Kim naming ${name}`);
    expect.equal(kim.reduce((sum, n) => sum + n.count, 0), 1, 'Kim gets one Notification');
    const told = `${kim[0]?.title ?? ''} ${kim[0]?.body ?? ''}`;
    expect.ok(told.includes(name) && told.includes('First tip'), `it names the workflow and the step: ${told}`);
    expect.equal((await failureNotices(h, expect, USER, name)).reduce((sum, n) => sum + n.count, 0), 0, 'Sam gets none');
  },
  'workflows.errors.ac1': async ({ h, expect }) => {
    const from = await sender(h, expect);
    const name = `Welcome series ${key('n')}`;
    const stepId = key('sms');
    const wf = await live(h, expect, name, manual([sms('Your first tip', from, stepId)]));
    const ids = await many(h, expect, 30, (i) => ({ phone: ident(h, `+1202555${String(3000 + i)}`) }));
    await withEmptyWallet(h, async () => {
      const result = await done(expect, rest(h, USER), W.Enrol, { workflowId: wf.id, recordIds: ids }, 'enrolling 30 Contacts');
      const waiting: Enrollment[] = [];
      for (const e of result.enrollments) waiting.push(await settle(h, expect, e.id));
      for (const e of waiting) stuck(expect, e, stepId, ['wallet'], 'each waits at the SMS step');
      const listed = await poll(async () => {
        const found = await problems(h, expect, wf.id);
        return found.length === 1 && found[0]?.waiting === 30 ? found : null;
      }, 'one problem with 30 Records waiting');
      expect.ok(/wallet/i.test(`${listed[0]?.message ?? ''} ${listed[0]?.fix ?? ''}`), `the problem says the Wallet is empty: ${JSON.stringify(listed[0])}`);
      const text = await attention(h, ADMIN, 'Acme');
      expect.ok(text.includes('wallet') && text.includes('30'), `Needs attention has one item saying the Wallet is empty with 30 Records waiting: ${text.slice(0, 600)}`);
      await topUp(h, expect);
      for (const e of waiting) await settle(h, expect, e.id, (x) => x.waitingOn?.kind !== 'problem', 'the Enrollment to carry on after the top-up');
      await poll(async () => ((await problems(h, expect, wf.id)).length === 0 ? true : null), 'the problem to clear');
      await attentionLacks(expect, h, ADMIN, [name], 'the Needs attention item clears', 'Acme');
    });
  },
  'workflows.errors.ac5': async ({ h, expect }) => {
    const { workflowId, waiting } = await walletProblem(h, expect, 5, async (workflowId, stepId, ids) => {
      const result = await done(expect, rest(h, USER), W.Enrol, { workflowId, recordIds: ids }, 'enrolling 5 Contacts');
      const waiting: Enrollment[] = [];
      for (const e of result.enrollments) waiting.push(await settle(h, expect, e.id));
      for (const e of waiting) stuck(expect, e, stepId, [], 'each waits on the problem');
      return { workflowId, waiting };
    });
    const routine = h.routine(ADMIN, { subAccount: 'Acme', tools: [W.EnrollmentRetry.name] });
    const retried = await done(expect, routine.driver('internal'), W.EnrollmentRetry, { workflowId }, "the Admin's Routine retrying failed workflow steps");
    expect.equal(retried.results.length, 5, 'it retries the 5');
    for (const e of waiting) {
      const after = await settle(h, expect, e.id, (x) => x.waitingOn?.kind !== 'problem', 'the Enrollment to carry on');
      expect.ok(after.waitingOn?.kind !== 'problem', 'it carries on');
    }
    const logged = (await entries(h, waiting.map((e) => e.id))).filter((entry) => entry.action === W.EnrollmentRetry.name);
    expect.ok(logged.length > 0, 'the retry is in the Activity log');
    for (const entry of logged) {
      expect.equal({ kind: entry.principalKind, id: entry.principalId, onBehalfOf: entry.onBehalfOf }, { kind: 'routine', id: routine.grant.id, onBehalfOf: userId(h, ADMIN) }, 'it names the Routine and its sponsor');
    }
  },
  'workflows.errors.ac2': async ({ h, expect }) => {
    await walletProblem(h, expect, 5, async (workflowId, stepId, ids) => {
      const result = await done(expect, rest(h, USER), W.Enrol, { workflowId, recordIds: ids }, 'enrolling 5 Contacts');
      const waiting: Enrollment[] = [];
      for (const e of result.enrollments) waiting.push(await settle(h, expect, e.id));
      for (const e of waiting) stuck(expect, e, stepId, [], 'each waits on the problem');
      await withRole(h, KIM, VIEW_ONLY, async () => {
        for (const d of h.as(KIM, { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, W.EnrollmentRetry, { ids: waiting.map((e) => e.id) }), `retrying them over ${d.surface}`);
      });
      for (const e of waiting) stuck(expect, await settle(h, expect, e.id), stepId, [], 'they keep waiting');
    });
  },
  'workflows.errors.ac3': async ({ h, expect }) => {
    const wf = await live(h, expect, 'Welcome series', manual([wait(10, 'minutes')]));
    const a = await ada(h, expect);
    const e = await run(h, expect, wf.id, a.id);
    expect.equal(e.waitingOn?.kind, 'wait', 'Ada waits at an ordinary wait');
    expect.equal((await done(expect, rest(h, USER), W.EnrollmentRetry, { ids: [e.id] }, 'retrying it')).results, [], 'nothing is retried');
  },
  'workflows.errors.ac4': async ({ h, expect }) => {
    const from = await sender(h, expect);
    const name = `Welcome series ${key('n')}`;
    const wf = await live(h, expect, name, manual([sms('Your first tip', from)]));
    const a = await ada(h, expect);
    const mark = h.fakes.sms.sent.length;
    const failing = refuseSms(h, 2);
    try {
      const e = await run(h, expect, wf.id, a.id, {}, (x) => x.status === 'finished');
      expect.equal(failing.refused(), 2, 'the provider refused the first two attempts');
      expect.equal(textsTo(h, a.phone ?? '', mark).length, 1, 'the third attempt sends one SMS');
      expect.ok(!/retr|attempt/i.test(JSON.stringify(e.log)), 'nothing shown about the Enrollment mentions the retries');
    } finally {
      failing.restore();
    }
    expect.equal((await problems(h, expect, wf.id)).length, 0, 'no problem is listed');
    await attentionLacks(expect, h, ADMIN, [name], 'Needs attention stays empty of it', 'Acme');
  },
  'workflows.errors.ac7': async ({ h, expect }) => {
    await walletProblem(h, expect, 500, async (workflowId, stepId, ids) => {
      await done(expect, rest(h, USER), W.Enrol, { workflowId, recordIds: ids }, 'enrolling 500 Contacts');
      const listed = await poll(
        async () => {
          const found = await problems(h, expect, workflowId);
          return found.length === 1 && found[0]?.waiting === 500 ? found : null;
        },
        'one problem with 500 Records waiting',
        180_000,
      );
      expect.equal(listed[0]?.stepId, stepId, 'the item names the failing step');
    });
  },
} satisfies Bindings;

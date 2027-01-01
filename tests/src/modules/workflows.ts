// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { walletRefused } from '@mados/shared';
import type { Harness } from '../boot.ts';
import { defineHarnessModule, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import { textingNumber } from '../texting-number.ts';

let made = 0;

const texting = new Set<string | null>();

const unique = () => `${Date.now().toString(36)}${++made}`;

type Call = ObjectMakerContext['call'];

async function workflow({ call }: Pick<ObjectMakerContext, 'call'>): Promise<string> {
  const n = unique();
  const folder = await call('workflows.folders.create', { name: `Maker folder ${n}` });
  const definition = (tag: string) => ({
    format: 1,
    triggers: [{ id: 'hook', kind: 'inbound-webhook', options: { mapping: { email: 'email' }, keep: [], mayAddContacts: false, requireSignature: false }, start: 'tag1' }],
    steps: [
      { id: 'tag1', kind: 'tags', action: 'add', tags: [tag], next: 'fmt1' },
      { id: 'fmt1', kind: 'formatter', op: 'text.upper', inputs: ['{{record.firstName}}'], output: 'upper', next: null },
    ],
  });
  const created = await call('workflows.create', { name: `Maker workflow ${n}`, type: 'marketing', folderId: folder['id'], from: definition('one') });
  const id = String(created['id']);
  await call('workflows.publish', { id });
  await call('workflows.publish', { id });
  await call('workflows.update', { id, definition: definition('two') });
  return id;
}

async function liveWithOne(call: Call, name: string, steps: readonly Record<string, unknown>[]): Promise<{ workflowId: string; enrollmentId: string }> {
  const n = unique();
  const created = await call('workflows.create', { name: `${name} ${n}`, type: 'marketing', from: { format: 1, triggers: [], steps } });
  const workflowId = String(created['id']);
  await call('workflows.publish', { id: workflowId });
  const contact = await call('contacts.create', { firstName: 'Avery', lastName: 'Lane', email: `avery.lane.${n}@example.com` });
  const out = await call('workflows.enrol', { workflowId, recordIds: [contact['id']] });
  const first = (out['enrollments'] as { id: string }[] | undefined)?.[0];
  if (!first) throw new Error(`${name}: workflows.enrol enrolled nobody: ${JSON.stringify(out)}`);
  return { workflowId, enrollmentId: first.id };
}

function placeOf(h: Harness, subAccountId: string | null): { accountId: string; subAccountId: string } {
  return { accountId: h.world.account('Harbor').id, subAccountId: subAccountId ?? h.world.subAccount('Acme').id };
}

async function runStep(h: Harness, place: { accountId: string; subAccountId: string }, workflowId: string, enrollmentId: string, stepId: string): Promise<Record<string, unknown>> {
  const outcome = await h.runtime.run(
    'workflows.steps.run',
    { enrollmentId, stepId },
    { tenant: { accountId: place.accountId, subAccountId: place.subAccountId, principal: { kind: 'workflow', id: workflowId }, permissionVersion: 1 }, surface: 'workflow' },
  );
  if (!outcome.ok) throw new Error(`workflows.steps.run of ${stepId} for ${enrollmentId} failed: ${JSON.stringify(outcome.error)}`);
  return outcome.data as Record<string, unknown>;
}

export default defineHarnessModule({
  name: 'workflows',
  after: ['records', 'contacts'],
  compose({ pools, now, harness }) {
    return {
      tools: moduleTools('workflows'),
      stableMissingSteps: ['workflows.restore'],
      makers: {
        'workflows:workflow': workflow,
        'workflows:enrollment': async ({ call }) => {
          const workflowId = await workflow({ call });
          const contact = await call('contacts.create', { firstName: 'Enrolled', email: `enrolled-${unique()}@example.com` });
          const out = await call('workflows.enrol', { workflowId, recordIds: [contact['id']] });
          const first = (out['enrollments'] as { id: string }[] | undefined)?.[0];
          if (!first) throw new Error('the maker workflow enrolled nobody');
          return first.id;
        },
        'workflows.ab-tests:workflow': async ({ call, subAccountId }) => {
          const h = harness();
          const { workflowId, enrollmentId } = await liveWithOne(call, 'Subject line test', [
            { id: 'test1', kind: 'ab-test', goal: { event: 'reply', withinDays: 7 }, branches: [{ id: 'a', percent: 50, next: 'tagA' }, { id: 'b', percent: 50, next: 'tagB' }] },
            { id: 'tagA', kind: 'tags', action: 'add', tags: ['subject-a'], next: null },
            { id: 'tagB', kind: 'tags', action: 'add', tags: ['subject-b'], next: null },
          ]);
          const ran = await runStep(h, placeOf(h, subAccountId), workflowId, enrollmentId, 'test1');
          if (ran['outcome'] !== 'branched') throw new Error(`the A/B test step did not take a path: ${JSON.stringify(ran)}`);
          return workflowId;
        },
        'workflows.approvals:approval': async ({ call, subAccountId }) => {
          const h = harness();
          const approver = h.world.user('Owner of Harbor').id;
          const { workflowId, enrollmentId } = await liveWithOne(call, 'Quote approval', [
            {
              id: 'approve1',
              kind: 'approval',
              approverIds: [approver],
              subject: 'Approve the quote before it goes out',
              waitHours: 48,
              branches: [
                { id: 'approved', next: 'tagApproved' },
                { id: 'rejected', next: null },
                { id: 'no-answer', next: null },
              ],
            },
            { id: 'tagApproved', kind: 'tags', action: 'add', tags: ['quote-approved'], next: null },
          ]);
          const ran = await runStep(h, placeOf(h, subAccountId), workflowId, enrollmentId, 'approve1');
          const requestId = (ran['output'] as { requestId?: unknown } | null)?.requestId;
          if (typeof requestId !== 'string') throw new Error(`the approval step filed no request: ${JSON.stringify(ran)}`);
          return requestId;
        },
      },
      exampleFills: {
        'workflows.scheduled-pauses.update': async ({ call }) => {
          const { workflowId } = await liveWithOne(call, 'Holiday reminders', [{ id: 'tag1', kind: 'tags', action: 'add', tags: ['reminded'], next: null }]);
          const from = now() + 7 * 86_400_000;
          return { pauses: [{ name: 'Christmas closing', from: new Date(from).toISOString(), to: new Date(from + 3 * 86_400_000).toISOString(), workflowIds: [workflowId] }] };
        },
        'workflows.enrollments.move': async ({ call }) => {
          const { enrollmentId } = await liveWithOne(call, 'Recall reminders', [
            { id: 'wait1', kind: 'wait', for: { amount: 3, unit: 'days' }, next: 'tag1' },
            { id: 'tag1', kind: 'tags', action: 'add', tags: ['recall-due'], next: null },
          ]);
          return { id: enrollmentId, stepId: 'tag1' };
        },
        'workflows.enrollments.retry': async ({ call, fakes, subAccountId }) => {
          const h = harness();
          const place = placeOf(h, subAccountId);
          if (!texting.has(subAccountId)) {
            await h.as('Owner of Harbor', { subAccount: null }).driver('rest').call('wallet.topups.create', { amount: { amountMicros: 1_000_000_000, currency: 'USD' } });
            await textingNumber({ call, fakes, subAccountId }, pools.migrator);
            texting.add(subAccountId);
          }
          const { workflowId, enrollmentId } = await liveWithOne(call, 'Welcome texts', [{ id: 'sms1', kind: 'send', channel: 'sms', body: 'Welcome aboard: reply with any question.', next: null }]);
          const { rows } = await pools.migrator.query<{ contract: number | null }>(
            `SELECT (v.contracts ->> 'send')::int AS contract FROM workflow_enrollments e
               JOIN workflow_versions v ON v.account_id = e.account_id AND v.workflow_id = e.workflow_id AND v.number = e.version
              WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3`,
            [place.subAccountId, place.accountId, enrollmentId],
          );
          if (!rows[0]) throw new Error(`the Enrollment ${enrollmentId} of ${workflowId} is not stored`);
          const at = now();
          const reason = walletRefused('wallet_empty');
          const entry = { stepId: 'sms1', at: new Date(at).toISOString(), outcome: 'waiting', branch: null, reason, input: null, output: null, messageId: null, contract: rows[0].contract ?? 1 };
          const waiting = { kind: 'problem', until: new Date(at + 10 * 60_000).toISOString(), reason, requestId: null };
          const saved = await pools.migrator.query(
            `UPDATE workflow_enrollments SET log = log || $4::jsonb, current_step_id = 'sms1', waiting_on = $5::jsonb, row_version = row_version + 1
              WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status = 'active'`,
            [place.subAccountId, place.accountId, enrollmentId, JSON.stringify([entry]), JSON.stringify(waiting)],
          );
          if (saved.rowCount !== 1) throw new Error(`the Enrollment ${enrollmentId} is no longer active to wait at its text step`);
          const shown = await call('workflows.enrollments.get', { id: enrollmentId });
          const shownWaiting = shown['waitingOn'] as { kind?: unknown } | null | undefined;
          if (shown['currentStepId'] !== 'sms1' || shownWaiting?.kind !== 'problem') {
            throw new Error(`the Enrollment ${enrollmentId} does not wait on a problem at its text step: ${JSON.stringify({ at: shown['currentStepId'], waitingOn: shownWaiting })}`);
          }
          return { ids: [enrollmentId] };
        },
      },
    };
  },
});

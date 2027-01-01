// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { holdQueued, type HeldQueue } from '../hold.ts';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'snapshots',
  after: ['records'],
  compose({ harness, catalog }) {
    const items = (): unknown => (catalog().find((tool) => tool.name === 'snapshots.create')?.examples[0] as { items?: unknown } | undefined)?.items ?? [];
    let held: Promise<HeldQueue> | null = null;
    const holdApplies = (): Promise<HeldQueue> => (held ??= holdQueued(harness(), 'engine.jobs', 'claimed_until', { kind: 'snapshots.apply' }));
    const snapshotOf = async (call: (tool: string, input: unknown) => Promise<Record<string, unknown>>): Promise<string> =>
      String((await call('snapshots.create', { name: `Kit ${randomUUID().slice(0, 8)}`, fromSubAccountId: harness().world.subAccount('Acme').id, items: items() }))['id']);
    return {
      tools: moduleTools('snapshots'),
      close: async () => {
        await (await held)?.release();
      },
      makers: {
        'snapshots.jobs:job': async ({ tool, call }) => {
          if (tool === 'snapshots.jobs.pause') await holdApplies();
          return String((await call('snapshots.apply', { starterId: 'plumbing', subAccountIds: [harness().world.subAccount('Acme').id] }))['jobId']);
        },
        'snapshots:fromSubAccount': () => Promise.resolve(harness().world.subAccount('Acme').id),
        'snapshots.share-links:shareLink': async ({ tool, call }) => {
          const snapshotId = await snapshotOf(call);
          if (tool === 'snapshots.share-links.create') return snapshotId;
          return String((await call('snapshots.share-links.create', { id: snapshotId }))['id']);
        },
      },
      exampleFills: {
        'snapshots.import': async () => {
          const kestrel = harness().as('Owner of Kestrel', { subAccount: null }).driver('rest');
          const must = async (tool: string, input: unknown): Promise<Record<string, unknown>> => {
            const out = await kestrel.call(tool, input);
            if (!out.ok) throw new Error(`Kestrel's Owner: ${tool} failed: ${JSON.stringify(out.error)}`);
            return out.data as Record<string, unknown>;
          };
          const client = await must('clients.create', { name: `Shared from ${randomUUID().slice(0, 8)}`, timeZone: 'UTC' });
          const snapshot = await must('snapshots.create', { name: `Kestrel kit ${randomUUID().slice(0, 8)}`, fromSubAccountId: client['id'], items: items() });
          const link = await must('snapshots.share-links.create', { id: snapshot['id'] });
          return { token: String(link['token']) };
        },
        'snapshots.jobs.switch-on': async ({ call }) => {
          const client = await call('clients.create', { name: `Switched on ${randomUUID().slice(0, 8)}`, timeZone: 'UTC' });
          const job = await call('snapshots.apply', { starterId: 'plumbing', subAccountIds: [client['id']] });
          const jobId = String(job['jobId']);
          for (const end = Date.now() + 60_000; ; await new Promise((again) => setTimeout(again, 250))) {
            await harness().engine?.settle();
            const { rows } = await harness().pools.admin.query<{ status: string }>('SELECT status FROM snapshot_job_results WHERE job_id = $1', [jobId]);
            if (rows[0]?.status === 'done') return { jobId, subAccountId: client['id'] };
            if (Date.now() > end) throw new Error(`the apply left its Sub-account ${rows[0]?.status}`);
          }
        },
        'snapshots.update-applied': async ({ call }) => {
          const id = await snapshotOf(call);
          const client = await call('clients.create', { name: `Applied ${randomUUID().slice(0, 8)}`, timeZone: 'UTC' });
          await call('snapshots.apply', { id, version: 1, subAccountIds: [client['id']] });
          const next = await call('snapshots.update', { id });
          return { id, version: Number(next['version'] ?? 2), subAccountIds: [client['id']] };
        },
      },
    };
  },
});

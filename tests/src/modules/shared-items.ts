// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { holdQueued, type HeldQueue } from '../hold.ts';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'shared-items',
  after: ['records'],
  compose({ catalog, harness }) {
    let held: Promise<HeldQueue> | null = null;
    const holdPushes = (): Promise<HeldQueue> => (held ??= holdQueued(harness(), 'engine.jobs', 'claimed_until', { kind: 'shared-items.push' }, { keep: true }));
    return {
      tools: moduleTools('shared-items'),
      close: async () => {
        await (await held)?.release();
      },
      makers: {
        'shared-items.copies:object': async ({ call }) => {
          const tag = await call('tags.create', { name: `Object ${randomUUID()}` });
          if (typeof tag['id'] !== 'string') throw new Error('tags.create answered no id');
          return tag['id'];
        },
        'shared-items:subAccount': async ({ tool, call, made }) => {
          const acme = harness().world.subAccount('Acme').id;
          if (tool === 'shared-items.follow') {
            const id = made['id'];
            if (typeof id !== 'string') throw new Error('shared-items.follow names no Shared item to follow');
            await call('shared-items.link', { id, subAccountIds: [acme] });
            await harness().as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest').call('shared-items.override', { id });
          }
          return acme;
        },
        'shared-items.pushes:pushe': async ({ tool, call }) => {
          if (tool === 'shared-items.pushes.pause') await holdPushes();
          const [example] = catalog().find((tool) => tool.name === 'shared-items.create')?.examples ?? [];
          if (!example) throw new Error('shared-items.create has no example to make an item from');
          const item = await call('shared-items.create', { ...example, name: `Pushed ${randomUUID().slice(0, 8)}` });
          const id = String(item['id']);
          const pausing = tool === 'shared-items.pushes.pause';
          const places = pausing ? [harness().world.subAccount('Acme').id, harness().world.subAccount('Birch').id] : [harness().world.subAccount('Acme').id];
          await call('shared-items.link', { id, subAccountIds: places });
          const [next] = catalog().find((tool) => tool.name === 'shared-items.publish')?.examples ?? [];
          const published = await call('shared-items.publish', { id, definition: (next as { definition?: unknown } | undefined)?.definition, ...(pausing ? { stageSize: 1 } : {}) });
          const push = (published['push'] as { id?: unknown } | undefined)?.id;
          if (typeof push !== 'string') throw new Error(`shared-items.publish answered no push: ${JSON.stringify(published)}`);
          return push;
        },
        'shared-items:item': async ({ call, subAccountId }) => {
          const [example] = catalog().find((tool) => tool.name === 'shared-items.create')?.examples ?? [];
          if (!example) throw new Error('shared-items.create has no example to make an item from');
          const item = await call('shared-items.create', { ...example, name: `Shared ${randomUUID().slice(0, 8)}` });
          const id = String(item['id']);
          if (subAccountId !== null) await call('shared-items.link', { id, subAccountIds: [subAccountId] });
          return id;
        },
      },
    };
  },
});

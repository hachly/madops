// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import { DEFAULT_FILE_ORIGIN, fileLinks, fileServer, postgresFileStore } from '@mados/records';
import { newId } from '@mados/shared';
import { defineHarnessModule, type ObjectMaker } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'records',
  compose({ pools, now, options, rust }) {
    const { wrap, ...own } = options.records ?? {};
    let stopped = false;
    rust.bridge('fakes/records/bulk-stopped', () => Promise.resolve(stopped));
    const links = fileLinks({ origin: own.fileOrigin ?? DEFAULT_FILE_ORIGIN, secret: own.fileSecret ?? randomBytes(32), now });
    const made = {
      tools: moduleTools('records'),
      links,
      files: fileServer({ links, store: postgresFileStore(pools.migrator), reader: pools.migrator }),
      bulk: { stop: () => { stopped = true; } },
    };
    const records = wrap ? wrap(made) : made;
    let next = 0;
    const idOf = (data: Record<string, unknown>) => {
      if (typeof data['id'] !== 'string') throw new Error(`expected an id, got ${JSON.stringify(data)}`);
      return data['id'];
    };
    const label: ObjectMaker = async ({ call }) =>
      idOf(await call('records.link-labels.create', { name: `harness link ${next++} ${newId().slice(-8)}`, fromKind: 'contact', toKind: 'contact' }));
    const end: ObjectMaker = async ({ call }) => idOf(await call('records.create', { kind: 'contact', fields: { firstName: 'Link', lastName: `End ${next++} ${newId().slice(-8)}` } }));
    const linked: ObjectMaker = async (context) => {
      const recordId = context.made['recordId'];
      if (typeof recordId !== 'string') throw new Error(`${context.tool} names no Record to link the other end to`);
      const toId = await end(context);
      await context.call('records.links.add', { fromId: recordId, toId, labelId: await label(context) });
      return toId;
    };
    return {
      tools: records.tools,
      exampleFills: {
        'records.files.attach': async ({ call }) => ({ recordId: idOf(await call('contacts.create', { firstName: 'Second', lastName: `Record ${next++} ${newId().slice(-8)}` })) }),
      },
      makers: { 'records.links:label': label, 'records.links:from': end, 'records.links:to': end, 'records.links.primary:other': linked },
      records,
    };
  },
});

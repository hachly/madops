// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { download } from './attack-contacts.ts';
import { bootRecords, ok, rest } from './attack-records.ts';

it('exports custom fields whose keys also name properties of a Contact or Opportunity', async () => {
  const h = await bootRecords();
  try {
    const caller = rest(h);
    const pipeline = ok<{ id: string; stages: { id: string }[] }>(
      await caller.call('pipelines.create', { name: 'Sales', stages: [{ name: 'New' }, { name: 'Called' }] }),
      'create a pipeline',
    );
    const contact = ok<{ id: string }>(await caller.call('contacts.create', { firstName: 'Tina' }), 'add a Contact');
    for (const kind of ['contact', 'opportunity']) {
      const fields: Record<string, string> = {};
      const names = ['ID', 'Version', 'Fields', ...(kind === 'contact' ? ['Phones', 'Emails', 'Dnd', 'Handles'] : [])];
      for (const name of names) {
        const { key } = ok<{ key: string }>(await caller.call('custom-fields.create', { kind, name, type: 'text' }), 'create a field');
        fields[key] = `Custom ${key}`;
      }
      const module = kind === 'contact' ? 'contacts' : 'opportunities';
      const data = kind === 'contact'
        ? { firstName: 'Jim', email: 'jim@example.com' }
        : { name: 'New deal', pipelineId: pipeline.id, stageId: pipeline.stages[0]?.id, contactId: contact.id };
      const { id } = ok<{ id: string }>(await caller.call(`${module}.create`, { ...data, fields }), 'add a record');
      const columns = [...Object.keys(fields), 'id'];
      const result = ok<{ fileId: string }>(
        await caller.call(`${module}.export.start`, { selection: { ids: [id] }, columns }),
        'export the custom fields',
      );
      expect(await download(h, caller, result.fileId)).toBe(`${columns.join(',')}\n${columns.map((key) => fields[key]).join(',')}\n`);
    }
  } finally {
    await h.close();
  }
});

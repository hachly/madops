// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Table } from '@airtable/blocks/base/models';

const AT_ONCE = 50;

export interface ContactIdFor {
  recordId: string;
  contactId: string;
}

export async function writeBack(table: Table, fieldId: string, ids: ContactIdFor[]): Promise<{ left: ContactIdFor[]; why: string | null }> {
  const allowed = table.checkPermissionsForUpdateRecords(ids.slice(0, 1).map(({ recordId }) => ({ id: recordId, fields: { [fieldId]: '' } })));
  if (!allowed.hasPermission) return { left: ids, why: allowed.reasonDisplayString };
  const left: ContactIdFor[] = [];
  let why: string | null = null;
  const write = async (batch: ContactIdFor[]): Promise<void> => {
    try {
      await table.updateRecordsAsync(batch.map(({ recordId, contactId }) => ({ id: recordId, fields: { [fieldId]: contactId } })));
    } catch (error) {
      if (batch.length === 1) {
        why = error instanceof Error ? error.message : String(error);
        left.push(...batch);
        return;
      }
      const half = Math.ceil(batch.length / 2);
      await write(batch.slice(0, half));
      await write(batch.slice(half));
    }
  };
  for (let at = 0; at < ids.length; at += AT_ONCE) await write(ids.slice(at, at + AT_ONCE));
  return { left, why };
}

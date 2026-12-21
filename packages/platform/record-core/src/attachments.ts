// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { uuidv7, type RoleAction, type ToolContext } from '@mados/tools';
import type { ClientBase } from 'pg';
import { rows, type Place } from './util.ts';

export interface FilePut {
  put(db: ClientBase, place: Place, key: string, content: Buffer): Promise<void>;
}

export interface FileOwner {
  canOpen(context: ToolContext, place: Place, ownerId: string, fileId?: string): Promise<boolean>;
  right?: { module: string; action: RoleAction };
}

export async function addOwnedFile(
  db: ClientBase,
  place: Place,
  store: FilePut,
  file: { ownerKind: string; ownerId: string; name: string; contentType: string; content: Buffer; createdBy: { kind: string; id: string } },
): Promise<{ id: string; version: number }> {
  const id = uuidv7();
  const key = `${place.subAccountId}/${file.ownerKind}/${file.ownerId}/${id}`;
  await store.put(db, place, key, file.content);
  const [row] = await rows<{ version: string }>(
    db,
    `INSERT INTO owned_files (sub_account_id, account_id, id, owner_kind, owner_id, name, content_type, size, storage_key, created_by_kind, created_by_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING version`,
    [place.subAccountId, place.accountId, id, file.ownerKind, file.ownerId, file.name.slice(0, 255), file.contentType, file.content.length, key, file.createdBy.kind, file.createdBy.id],
  );
  return { id, version: Number(row?.version ?? 1) };
}

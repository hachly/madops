// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ClientBase } from 'pg';
import * as z from 'zod';
import type { PrincipalKind, TenantContext } from '../shared-shapes.ts';
import { defineTool, kept } from '../define-tool.ts';
import type { AnyTool, ToolContext } from '../define-tool.ts';
import { ToolError } from '../errors.ts';
import { uuidv7 } from '../ids.ts';
import { isRecordVisible } from '../visibility.ts';
import { BoundedInstant } from '@mados/shared/local-time';

const Note = z.object({
  id: z.uuid(),
  body: z.string(),
  tags: z.array(z.string()),
  createdAt: BoundedInstant,
  removedAt: BoundedInstant.nullable(),
  createdBy: z.object({ kind: z.string(), id: z.string() }),
});
export type Note = z.infer<typeof Note>;

const NoteId = z.object({ id: z.uuid().describe('The note id.') });

const PRINCIPALS: readonly PrincipalKind[] = [
  'user',
  'connected-assistant',
  'in-app-assistant',
  'routine',
  'workflow',
  'app',
];

const NOT_COPIED = {
  snapshots: 'not-applicable',
  sharedItems: 'not-applicable',
  reason: 'Notes are Record data, not configuration.',
} as const;

const NOTE_KIND = 'note';

const notFound = () => new ToolError({ code: 'not_found', message: 'Not found.' });

export class NoteStore {
  readonly #notes = new Map<string, Map<string, Note>>();
  readonly #versions = new Map<string, number>();

  #bucket(tenant: TenantContext): Map<string, Note> {
    const key = `${tenant.accountId}/${tenant.subAccountId ?? ''}`;
    let bucket = this.#notes.get(key);
    if (!bucket) {
      bucket = new Map();
      this.#notes.set(key, bucket);
    }
    return bucket;
  }

  put(tenant: TenantContext, note: Note): Note {
    this.#bucket(tenant).set(note.id, note);
    this.#versions.set(note.id, (this.#versions.get(note.id) ?? 0) + 1);
    return note;
  }

  get(tenant: TenantContext, id: string): Note {
    const note = this.#bucket(tenant).get(id);
    if (!note) throw notFound();
    return note;
  }

  version(id: string): number {
    return this.#versions.get(id) ?? 0;
  }

  list(tenant: TenantContext): Note[] {
    return [...this.#bucket(tenant).values()];
  }

  count(): number {
    let total = 0;
    for (const bucket of this.#notes.values()) total += bucket.size;
    return total;
  }
}

interface Versioned {
  note: Note;
  version: number;
}

interface Notes {
  insert(note: Note): Promise<Versioned>;
  read(id: string): Promise<Versioned>;
  lock(id: string): Promise<Versioned>;
  setRemovedAt(id: string, removedAt: string | null): Promise<Versioned>;
}

function memoryNotes(store: NoteStore, tenant: TenantContext): Notes {
  const write = (note: Note): Promise<Versioned> => {
    store.put(tenant, note);
    return Promise.resolve({ note, version: store.version(note.id) });
  };
  const read = (id: string): Promise<Versioned> => Promise.resolve({ note: store.get(tenant, id), version: store.version(id) });
  return {
    insert: write,
    read,
    lock: read,
    setRemovedAt: (id, removedAt) => write({ ...store.get(tenant, id), removedAt }),
  };
}

interface NoteRow {
  id: string;
  body: string;
  tags: string[];
  created_at: Date;
  removed_at: Date | null;
  created_by_kind: string;
  created_by_id: string;
  version: string;
}

function fromRow(row: NoteRow): Versioned {
  return {
    note: {
      id: row.id,
      body: row.body,
      tags: row.tags,
      createdAt: row.created_at.toISOString(),
      removedAt: row.removed_at?.toISOString() ?? null,
      createdBy: { kind: row.created_by_kind, id: row.created_by_id },
    },
    version: Number(row.version),
  };
}

const COLUMNS = 'id, body, tags, created_at, removed_at, created_by_kind, created_by_id, version';

function databaseNotes(db: ClientBase, tenant: TenantContext): Notes {
  const one = (rows: NoteRow[]): Versioned => {
    const row = rows[0];
    if (!row) throw notFound();
    return fromRow(row);
  };
  return {
    async insert(note) {
      const { rows } = await db.query<NoteRow>(
        `INSERT INTO notes (sub_account_id, account_id, id, body, tags, created_at, removed_at, created_by_kind, created_by_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING ${COLUMNS}`,
        [tenant.subAccountId, tenant.accountId, note.id, note.body, note.tags, note.createdAt, note.removedAt, note.createdBy.kind, note.createdBy.id],
      );
      return one(rows);
    },
    async read(id) {
      const { rows } = await db.query<NoteRow>(`SELECT ${COLUMNS} FROM notes WHERE sub_account_id = $1 AND account_id = $2 AND id = $3`, [
        tenant.subAccountId,
        tenant.accountId,
        id,
      ]);
      return one(rows);
    },
    async lock(id) {
      const { rows } = await db.query<NoteRow>(
        `SELECT ${COLUMNS} FROM notes WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE`,
        [tenant.subAccountId, tenant.accountId, id],
      );
      return one(rows);
    },
    async setRemovedAt(id, removedAt) {
      const { rows } = await db.query<NoteRow>(
        `UPDATE notes SET removed_at = $4, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING ${COLUMNS}`,
        [tenant.subAccountId, tenant.accountId, id, removedAt],
      );
      return one(rows);
    },
  };
}

function ownerIds(note: Note): string[] {
  return note.createdBy.kind === 'user' ? [note.createdBy.id] : [];
}

function notesFor(store: NoteStore, context: ToolContext): Notes {
  const notes = context.db ? databaseNotes(context.db, context.tenant) : memoryNotes(store, context.tenant);
  const visible = (found: Versioned): Versioned => {
    if (!isRecordVisible(context.visibility, { ownerIds: ownerIds(found.note), followerIds: [] })) throw notFound();
    return found;
  };
  return {
    insert: (note) => notes.insert(note),
    read: async (id) => visible(await notes.read(id)),
    lock: async (id) => visible(await notes.lock(id)),
    setRemovedAt: (id, removedAt) => notes.setRemovedAt(id, removedAt),
  };
}

function record(context: ToolContext, before: Versioned | null, after: Versioned): Note {
  context.activity.change({
    recordKind: NOTE_KIND,
    recordId: after.note.id,
    before: before ? before.note : null,
    after: after.note,
    versionBefore: before?.version ?? null,
    versionAfter: after.version,
  });
  return after.note;
}

export function createNotesTools(store: NoteStore): AnyTool[] {
  const add = defineTool({
    name: 'notes.add',
    title: 'Add a note',
    description: 'Adds a note to the current Sub-account.',
    input: z.object({
      body: z.string().trim().min(1).max(5000).describe('The note text.'),
      tags: z.array(z.string().min(1).max(50)).max(20).optional().describe('Labels for the note.'),
    }),
    output: Note,
    scope: 'sub-account',
    tables: ['notes'],
    actionClass: 'reversible',
    undo: { tool: 'notes.remove' },
    caps: {},
    spends: false,
    permission: { module: 'notes', action: 'create' },
    principals: PRINCIPALS,
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: NOT_COPIED,
    examples: [{ body: 'Called back about the quote.', tags: ['follow-up'] }],
    mcp: { core: true },
    handler: async (input, context) => {
      const { tenant } = context;
      const added = await notesFor(store, context).insert({
        id: uuidv7(),
        body: input.body,
        tags: input.tags ?? [],
        createdAt: new Date(context.now()).toISOString(),
        removedAt: null,
        createdBy: { kind: tenant.principal.kind, id: tenant.principal.id },
      });
      return record(context, null, added);
    },
  });

  const get = defineTool({
    name: 'notes.get',
    title: 'Get a note',
    description: 'Gets one note by its id.',
    input: NoteId,
    output: Note,
    scope: 'sub-account',
    tables: [],
    actionClass: 'read',
    undo: { none: 'Reads change nothing.' },
    caps: {},
    spends: false,
    permission: { module: 'notes', action: 'view' },
    principals: PRINCIPALS,
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: NOT_COPIED,
    examples: [{ id: '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b' }],
    handler: async (input, context) => (await notesFor(store, context).read(input.id)).note,
  });

  const remove = defineTool({
    name: 'notes.remove',
    title: 'Remove a note',
    description: 'Moves a note to the trash, where it can be restored for 30 days.',
    input: NoteId,
    output: Note,
    scope: 'sub-account',
    tables: ['notes'],
    actionClass: 'reversible',
    undo: { tool: 'notes.restore' },
    caps: {},
    spends: false,
    permission: { module: 'notes', action: 'delete' },
    principals: PRINCIPALS,
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: NOT_COPIED,
    examples: [{ id: '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b' }],
    handler: async (input, context) => {
      const notes = notesFor(store, context);
      const before = await notes.lock(input.id);
      if (before.note.removedAt !== null) return kept(context, before.note);
      return record(context, before, await notes.setRemovedAt(input.id, new Date(context.now()).toISOString()));
    },
  });

  const restore = defineTool({
    name: 'notes.restore',
    title: 'Restore a note',
    description: 'Brings a note back from the trash.',
    input: NoteId,
    output: Note,
    scope: 'sub-account',
    tables: ['notes'],
    actionClass: 'reversible',
    undo: { tool: 'notes.remove' },
    caps: {},
    spends: false,
    permission: { module: 'notes', action: 'delete' },
    principals: PRINCIPALS,
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: NOT_COPIED,
    examples: [{ id: '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b' }],
    handler: async (input, context) => {
      const notes = notesFor(store, context);
      const before = await notes.lock(input.id);
      if (before.note.removedAt === null) throw new ToolError({ code: 'invalid_input', message: 'The note is not in the trash.' });
      return record(context, before, await notes.setRemovedAt(input.id, null));
    },
  });

  return [add, get, remove, restore];
}

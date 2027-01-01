// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { MadopsError, Unreachable, callTool } from './api.ts';
import type { CallOptions, Connection } from './api.ts';
import { PART_NAMES } from './contacts.ts';
import type { Part, Row } from './contacts.ts';

export type Outcome =
  | { state: 'created' | 'updated'; contactId: string; leftOut: string[] }
  | { state: 'failed'; why: string }
  | { state: 'unsent' };

export interface Sent {
  row: Row;
  outcome: Outcome;
}

const AT_ONCE = 6;

export function newRunId(): string {
  return [...crypto.getRandomValues(new Uint8Array(16))].map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

export async function operationIdFor(runId: string, connection: Connection, row: Row): Promise<string> {
  const parts = JSON.stringify([runId, connection.subAccountId ?? '', row.recordId, row.input]);
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(parts));
  return `airtable.${[...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, '0')).join('').slice(0, 48)}`;
}

interface Upserted {
  result: 'created' | 'updated';
  contact: { id: string };
  skipped?: { field: string }[];
}

async function sendOne(connection: Connection, runId: string, row: Row, options: CallOptions): Promise<Outcome> {
  const operationId = await operationIdFor(runId, connection, row);
  const answer = (await callTool(connection, 'contacts.upsert', true, row.input, { ...options, operationId })) as Upserted;
  return { state: answer.result, contactId: answer.contact.id, leftOut: (answer.skipped ?? []).map((s) => s.field) };
}

export interface Sending {
  connection: Connection;
  runId: string;
  rows: Row[];
  stopped: () => boolean;
  onOutcome: (sent: Sent) => void;
}

function reason(error: unknown): string {
  const fields = error instanceof MadopsError ? (error.body.fields ?? []) : [];
  const named = fields.flatMap(({ path, message }) => {
    const part = path.split('.')[0] ?? '';
    return part in PART_NAMES ? [`${PART_NAMES[part as Part]}: ${message}`] : [];
  });
  if (named.length > 0 && named.length === fields.length) return named.join(' ');
  return error instanceof Error ? error.message : String(error);
}

export async function sendAll({ connection, runId, rows, stopped, onOutcome }: Sending): Promise<string | null> {
  let next = 0;
  let halted: string | null = null;
  const ended = (): boolean => halted !== null || stopped();
  const worker = async (): Promise<void> => {
    for (;;) {
      const row = rows[next++];
      if (!row) return;
      if (ended()) {
        onOutcome({ row, outcome: { state: 'unsent' } });
        continue;
      }
      try {
        onOutcome({ row, outcome: await sendOne(connection, runId, row, { stopped: ended }) });
      } catch (error) {
        const why = reason(error);
        if (error instanceof Unreachable || (error instanceof MadopsError && error.status === 401)) halted ??= why;
        onOutcome({ row, outcome: { state: 'failed', why } });
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(AT_ONCE, rows.length) }, worker));
  return halted;
}

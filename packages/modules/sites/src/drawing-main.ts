// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createInterface } from 'node:readline';
import type { CodeRunResult } from '@mados/code-runtime';
import { createDrawing, DRAWING_METHODS, type CodeRunAsk } from './drawing.ts';

const write = (message: unknown) => process.stdout.write(`${JSON.stringify(message)}\n`);
const waiting = new Map<number, { resolve: (value: CodeRunResult) => void; reject: (error: Error) => void }>();
let next = 1;

function thrown(error: unknown): Record<string, unknown> {
  const own = typeof error === 'object' && error !== null ? { ...(error as Record<string, unknown>) } : {};
  const name = error instanceof Error ? error.name : 'Error';
  const kind = typeof error === 'object' && error !== null ? (error.constructor?.name ?? 'Error') : 'Error';
  return { ...own, name, class: kind, message: error instanceof Error ? error.message : String(error) };
}

async function answer(id: number, method: string, args: unknown[]): Promise<void> {
  const drawing = createDrawing((run: CodeRunAsk) => new Promise<CodeRunResult>((resolve, reject) => {
    const call = next++;
    waiting.set(call, { resolve, reject });
    write({ call, parent: id, method: 'codeRun', args: [run] });
  }));
  try {
    if (!(DRAWING_METHODS as readonly string[]).includes(method)) throw new Error(`The site renderer has no method ${method}`);
    const run = drawing[method as (typeof DRAWING_METHODS)[number]] as (...given: unknown[]) => unknown;
    const value = await run(...args);
    write({ id, value: value instanceof Uint8Array ? Buffer.from(value).toString('base64') : (value ?? null) });
  } catch (error) {
    write({ id, thrown: thrown(error) });
  }
}

const lines = createInterface({ input: process.stdin });
lines.on('line', (line) => {
  const message = JSON.parse(line) as { id?: number; reply?: number; method?: string; args?: unknown[]; value?: unknown; thrown?: { message?: string } };
  if (typeof message.reply === 'number') {
    const pending = waiting.get(message.reply);
    waiting.delete(message.reply);
    if (message.thrown) pending?.reject(new Error(message.thrown.message ?? 'The code run failed.'));
    else pending?.resolve(message.value as CodeRunResult);
    return;
  }
  if (typeof message.id === 'number') void answer(message.id, message.method ?? '', message.args ?? []);
});
lines.on('close', () => process.exit(0));

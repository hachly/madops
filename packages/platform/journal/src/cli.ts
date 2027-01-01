// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import pg from 'pg';
import { replayRecoveryJournal } from './replay.ts';
import { proveJournal } from './restore.ts';
import { fileJournalStore } from './file-store.ts';
import { gcsJournalStore, type JournalStore } from './store.ts';

function flag(args: readonly string[], name: string): string | undefined {
  const at = args.indexOf(`--${name}`);
  return at >= 0 ? args[at + 1] : undefined;
}

function usage(): never {
  process.stderr.write(
    'usage: DATABASE_MIGRATOR_URL=... node packages/platform/journal/src/cli.ts begin --lost-at <ISO> | replay (--bucket <name> [--third <name>] | --directory <path> [--third-directory <path>]) --cell <cell> [--lost-at <ISO> [--unproven <why>]] | reopen --evidence <text> | clear --condition charging|marketing|sessions --evidence <text>\n',
  );
  process.exit(2);
}

function replayStores(args: readonly string[]): { store: JournalStore; fallback?: JournalStore } {
  const directory = flag(args, 'directory');
  const thirdDirectory = flag(args, 'third-directory');
  const bucket = flag(args, 'bucket');
  const third = flag(args, 'third');
  if (directory || thirdDirectory) {
    if (!directory || bucket || third) usage();
    return {
      store: fileJournalStore({ directory, name: 'recovery' }),
      ...(thirdDirectory ? { fallback: fileJournalStore({ directory: thirdDirectory, name: 'third' }) } : {}),
    };
  }
  const access = process.env['GOOGLE_OAUTH_ACCESS_TOKEN'];
  if (!bucket || !access) usage();
  const token = () => Promise.resolve(access);
  return { store: gcsJournalStore({ bucket, token }), ...(third ? { fallback: gcsJournalStore({ bucket: third, token }) } : {}) };
}

const args = process.argv.slice(2);
const [command] = args;
const url = process.env['DATABASE_MIGRATOR_URL'];
if (!url || !['begin', 'replay', 'reopen', 'clear'].includes(command ?? '')) usage();
const by = flag(args, 'by') ?? `journal-cli:${process.env['USER'] ?? 'on-call'}`;
const lostAtText = flag(args, 'lost-at');
const lostAt = lostAtText === undefined ? null : new Date(lostAtText);
if (lostAt !== null && Number.isNaN(lostAt.getTime())) usage();

const migrator = new pg.Pool({ connectionString: url, max: 2, application_name: 'mados-journal-cli' });
const one = async <T>(sql: string, params: unknown[]): Promise<T | undefined> => (await migrator.query<{ v: T }>(sql, params)).rows[0]?.v;
const restoreId = async (): Promise<string> => {
  const id = flag(args, 'restore') ?? (await one<string | null>('SELECT recovery.current_restore() AS v', []));
  if (!id) throw new Error('no restore has begun on this database');
  return id;
};
try {
  if (command === 'begin') {
    if (lostAt === null) usage();
    process.stdout.write(`${JSON.stringify({ restore: await one<string>('SELECT recovery.restore_begin($1, $2) AS v', [lostAt, by]) })}\n`);
  } else if (command === 'reopen' || command === 'clear') {
    const evidence = flag(args, 'evidence');
    if (!evidence) usage();
    const id = await restoreId();
    const done =
      command === 'reopen'
        ? await one<boolean>('SELECT recovery.restore_reopen($1, $2, $3) AS v', [id, evidence, by])
        : await one<boolean>('SELECT recovery.restore_clear($1, $2, $3, $4) AS v', [id, flag(args, 'condition') ?? usage(), evidence, by]);
    const chargingHeld = await one<boolean>('SELECT engine.charging_held() AS v', []);
    process.stdout.write(`${JSON.stringify({ restore: id, [command === 'reopen' ? 'reopened' : 'cleared']: done === true, chargingHeld: chargingHeld === true })}\n`);
  } else {
    const cell = flag(args, 'cell');
    if (!cell) usage();
    const { store, fallback } = replayStores(args);
    const result = await replayRecoveryJournal({ migrator, store, ...(fallback ? { fallback } : {}), cell });
    let summary: Record<string, unknown> = { ...result };
    let proven = Object.keys(result.unapplied).length === 0;
    if (lostAt !== null) {
      const proof = await proveJournal({ store, ...(fallback ? { fallback } : {}), cell, lostAt, unproven: flag(args, 'unproven') ?? null, replay: result });
      const begun = await one<string | null>('SELECT id AS v FROM recovery.restores WHERE lost_at = $1 ORDER BY begun_at DESC LIMIT 1', [lostAt]);
      const id = begun ?? (await one<string>('SELECT recovery.restore_begin($1, $2) AS v', [lostAt, by]));
      const held = await one<Record<string, unknown>>('SELECT recovery.restore_replayed($1, $2, $3, $4) AS v', [id, proof.proven, proof.why, by]);
      const state = await one<{ proven: boolean; why: string | null }>("SELECT jsonb_build_object('proven', proven, 'why', unproven_why) AS v FROM recovery.restores WHERE id = $1", [id]);
      proven = state?.proven === true;
      summary = { ...summary, restore: id, proven, why: state?.why ?? null, held: held ?? {}, beat: proof.beat };
    }
    process.stdout.write(`${JSON.stringify(summary)}\n`);
    if (!proven) {
      const why = summary['why'];
      process.stderr.write(`not proven complete: ${typeof why === 'string' ? why : Object.keys(result.unapplied).join(', ')}\n`);
      process.exitCode = 3;
    }
  }
} finally {
  await migrator.end();
}

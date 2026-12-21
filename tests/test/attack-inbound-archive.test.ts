// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { rustServerBinary } from '../src/rust-server.ts';
import { spawn } from 'node:child_process';
import { hkdfSync, randomBytes } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { inboundArchive } from '@mados/journal';
import pg from 'pg';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { cloneTemplate, copyDatabase, databaseTarget, dropDatabase, type DatabaseTarget } from '../src/database.ts';
import type { FakeProviderAccount } from '../src/fakes-channels.ts';
import { startFakePubsub, type FakePubsub } from '../src/fakes-pubsub.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const TOPIC = 'projects/harness-recovery/topics/inbound-raw';
const MAIN_NUMBER = '+12025550100';
const SEED = randomBytes(32).toString('base64');
const KEY = Buffer.from(hkdfSync('sha256', Buffer.from(SEED, 'base64'), Buffer.alloc(0), 'mados:inbound-archive', 32));

let pubsub: FakePubsub;
let live: DatabaseTarget;
let backup: DatabaseTarget;
let h: Harness | null = null;
let since: Date;
let beforeBackup: { telegram: string; text: string; statuses: unknown[]; taken: number[] };
let keptBeforeBackup = 0;
const bodies: string[] = [];
let downText = '';

const archive = () => inboundArchive({ topic: TOPIC, endpoint: pubsub.url, token: null, key: KEY });
const harness = (database: DatabaseTarget) => boot({ database, engine: true, inbound: archive() });

function keptFor(body: string): number {
  const opener = archive();
  const forms = [body, encodeURIComponent(body), new URLSearchParams({ b: body }).toString().slice(2)];
  return pubsub.messages.filter((m) => {
    const input = JSON.stringify(opener.open({ data: m.data, attributes: m.attributes, messageId: m.messageId, publishTime: m.publishTime })?.input ?? null);
    return forms.some((form) => input.includes(form));
  }).length;
}

const check = <T>(on: Harness, name: string) => attackCheck<T>('inbound-archive.ts', name, { h: on, expect: acceptanceExpect, given: { pubsub: pubsub.url } });

beforeAll(async () => {
  pubsub = await startFakePubsub();
  live = await cloneTemplate(await acceptanceTemplate());
  since = new Date(Date.now() - 1_000);
  const first = await harness(live);
  let bot: FakeProviderAccount | undefined;
  let number: { sid: string; authToken: string } | undefined;
  try {
    await check(first, "Acme's Telegram bot and main number are connected");
    beforeBackup = await check(first, 'a Telegram message and a text taken');
    bot = first.fakes.telegram.account('Acme Telegram bot');
    number = first.fakes.sms.account(MAIN_NUMBER);
  } finally {
    await first.close();
  }
  if (!bot || !number) throw new Error("the first harness's fakes hold no Acme Telegram bot or main number");
  keptBeforeBackup = pubsub.messages.length;
  bodies.push(beforeBackup.telegram, beforeBackup.text);
  backup = databaseTarget(`${live.name}_b`);
  await copyDatabase(backup, live.name);
  h = await harness(live);
  h.fakes.telegram.adopt(bot);
  h.fakes.sms.adopt(MAIN_NUMBER, number);
}, 15 * 60_000);

afterAll(async () => {
  await h?.close();
  if (live) await dropDatabase(live);
  if (backup) await dropDatabase(backup);
  await pubsub?.close();
});

function inboundReplay(): Promise<{ code: number | null; result: Record<string, unknown> | null; output: string }> {
  return new Promise((resolve, reject) => {
    let output = '';
    let stdout = '';
    const child = spawn(rustServerBinary(), ['inbound-replay', '--since', since.toISOString()], {
      cwd: ROOT,
      env: {
        ...process.env,
        MADOS_ENVIRONMENT: 'local',
        DATABASE_APP_URL: backup.app,
        DATABASE_MIGRATOR_URL: backup.migrator,
        MADOS_NEUTRAL_DOMAIN: 'brand-host.net',
        MADOS_HOOK_BASE: 'https://hooks.mados.test',
        MADOS_FILE_ORIGIN: 'https://files.mados.localhost',
        MADOS_FIRST_RUN_AGENCY: '',
        MADOS_FIRST_OPERATOR_EMAIL: '',
        MADOS_KEY_SEED: SEED,
        MADOS_INBOUND_TOPIC: TOPIC,
        MADOS_INBOUND_ENDPOINT: pubsub.url,
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const timer = setTimeout(() => child.kill('SIGKILL'), 5 * 60_000);
    child.stdout.on('data', (c: Buffer) => {
      stdout += c.toString('utf8');
      output += c.toString('utf8');
    });
    child.stderr.on('data', (c: Buffer) => (output += c.toString('utf8')));
    child.on('error', reject);
    child.on('exit', (code) => {
      clearTimeout(timer);
      let result: Record<string, unknown> | null = null;
      for (const line of stdout.trim().split('\n')) {
        try {
          const parsed = JSON.parse(line) as Record<string, unknown>;
          if ('replayed' in parsed && !('severity' in parsed)) result = parsed;
        } catch {
        }
      }
      resolve({ code, result, output: output.slice(-3000) });
    });
  });
}

async function inBackup(texts: readonly string[]): Promise<number[]> {
  const client = new pg.Client({ connectionString: backup.admin });
  await client.connect();
  try {
    const counts: number[] = [];
    for (const body of texts) counts.push(Number((await client.query<{ n: string }>('SELECT count(*) AS n FROM messages WHERE body = $1', [body])).rows[0]?.n ?? 0));
    return counts;
  } finally {
    await client.end();
  }
}

describe('raw inbound events kept in the recovery region', () => {
  it('before the backup, a Telegram message and a text are taken, each kept on the topic', () => {
    expect({ statuses: beforeBackup.statuses, taken: beforeBackup.taken, kept: [keptFor(beforeBackup.telegram), keptFor(beforeBackup.text)] }).toEqual({ statuses: ['accepted', 'accepted'], taken: [1, 1], kept: [1, 1] });
  });

  it('while the recovery topic is down, a Telegram update is refused with a 500 and nothing is kept or taken, a text is taken anyway; once the topic is up, Telegram sending its update again is kept and taken once', async () => {
    if (!h) throw new Error('the second harness did not boot');
    const out = await check<Record<string, unknown> & { telegram: string; text: string }>(h, 'while the recovery topic is down');
    const { telegram, text, ...rest } = out;
    bodies.push(telegram);
    downText = text;
    expect(rest).toEqual({
      answers: { telegram: 500, text: 'accepted' },
      whileDown: { kept: 0, telegram: 0, text: 1 },
      telegramAgain: { answer: 'accepted', kept: 1, taken: 1 },
    });
  }, 300_000);

  it('with the topic up, a verified Telegram update is on the topic before it is taken, one with a wrong signature is never kept, and a text is kept too', async () => {
    if (!h) throw new Error('the second harness did not boot');
    const out = await check<Record<string, unknown> & { telegram: string; text: string }>(h, 'each verified event is kept before it is taken');
    const { telegram, text, ...rest } = out;
    bodies.push(telegram, text);
    expect(rest).toEqual({
      whileHeld: { waiting: 1, taken: 0 },
      answer: 'accepted',
      taken: 1,
      kept: { tool: 'conversations.events.receive', place: [true, true], holdsTheUpdate: true, eventId: true },
      wrongSignature: { refused: true, kept: 0, taken: 0 },
      textKept: { answer: 'accepted', kept: 1, taken: 1 },
    });
  }, 300_000);

  it('after a restore from the backup, inbound-replay --since takes each kept event the backup lacks once, skips the one it holds, and a second run takes nothing', async () => {
    if (h) await h.close();
    h = null;
    const kept = pubsub.messages.length;
    const lacked = kept - keptBeforeBackup;
    expect(await inBackup(bodies), 'the backup holds only what came before it').toEqual(bodies.map((_, i) => (i < 2 ? 1 : 0)));
    const first = await inboundReplay();
    expect({ code: first.code, result: first.result }, first.output).toEqual({ code: 0, result: { replayed: lacked, skipped: keptBeforeBackup, refused: 0, rejected: 0, failed: 0, newest: pubsub.messages.at(-1)?.publishTime ?? null } });
    expect(await inBackup(bodies), 'each kept event is in the restored database once').toEqual(bodies.map(() => 1));
    const second = await inboundReplay();
    expect({ code: second.code, result: second.result }, second.output).toEqual({ code: 0, result: { replayed: 0, skipped: kept, refused: 0, rejected: 0, failed: 0, newest: pubsub.messages.at(-1)?.publishTime ?? null } });
    expect(await inBackup(bodies), 'never twice').toEqual(bodies.map(() => 1));
    expect(await inBackup([downText])).toEqual([0]);
  }, 900_000);
});

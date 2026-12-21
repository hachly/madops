// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { runCli, type CliManifest } from '@mados/cli';
import { beforeAll, expect, it } from 'vitest';
import { boot } from '../src/boot.ts';
import { manifestOf } from '../src/drivers.ts';

let generated: CliManifest;
beforeAll(async () => {
  const h = await boot({});
  try {
    generated = { commands: manifestOf(h.registry).commands.filter(({ tool }) => tool === 'conversations.send') };
  } finally {
    await h.close();
  }
}, 120_000);

async function invoke(args: string[], manifest: CliManifest = generated) {
  const calls: { name: string; input: unknown }[] = [];
  const out: string[] = [];
  const errors: string[] = [];
  const code = await runCli(['conversations', 'send', ...args], {
    manifest, io: { stdout: (line) => out.push(line), stderr: (line) => errors.push(line) },
    call: (name, input) => {
      calls.push({ name, input });
      return Promise.resolve({ data: {}, operation: null });
    },
  });
  return { calls, code, out: out.join('\n'), errors: errors.join('\n') };
}

it.each([
  ['sms', 'sms'], ['provider:00000000-0000-4000-8000-000000000001', 'provider:00000000-0000-4000-8000-000000000001'],
  ['"sms"', 'sms'], ['"email"', 'email'], ['null', 'null'], ['false', 'false'], ['123', '123'],
])('passes the channel argument %s to the transport as text', async (arg, expected) => {
  const run = await invoke(['--channel', arg]);
  expect(run.code, run.errors).toBe(0);
  expect(run.calls).toEqual([{ name: 'conversations.send', input: { channel: expected } }]);
});

it('keeps structured flags JSON-only and describes the two input formats in command help', async () => {
  const valid = await invoke(['--variables', '{"firstName":"June"}']);
  expect(valid.code, valid.errors).toBe(0);
  expect(valid.calls[0]?.input).toEqual({ variables: { firstName: 'June' } });
  const invalid = await invoke(['--variables', 'June']);
  expect(invalid).toMatchObject({ code: 2, calls: [] });
  expect(invalid.errors).toContain('--variables must be JSON');
  const help = await invoke(['--help']);
  expect(help.code).toBe(0);
  expect(help.out).toContain('--channel <string>');
  expect(help.out).toContain('--variables <json>');
});

it('still uses JSON decoding for the original unannotated Channel flag in a cached manifest', async () => {
  const cached = structuredClone(generated);
  const flag = cached.commands[0]?.flags.find(({ name }) => name === 'channel');
  expect(flag?.type).toBe('json');
  if (!flag) throw new Error('Expected the generated channel flag');
  Reflect.deleteProperty(flag, 'acceptsBareString');
  const quoted = await invoke(['--channel', '"sms"'], cached);
  expect(quoted).toMatchObject({ code: 0, calls: [{ input: { channel: 'sms' } }] });
  const plain = await invoke(['--channel', 'sms'], cached);
  expect(plain).toMatchObject({ code: 2, calls: [] });
  expect(plain.errors).toContain('--channel must be JSON');
});

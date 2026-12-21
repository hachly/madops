// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot, defaultTools, sensitiveStandIn, type BootOptions, type Harness } from '../../src/index.ts';
import { INVARIANTS, checkTool, knownGaps } from '../../src/invariants/index.ts';
import { selection } from '../../src/plan.ts';

const options: BootOptions = {
  tools: (deps) => [...defaultTools(deps), sensitiveStandIn()],
  records: {
    wrap: (records) => {
      records.bulk.stop();
      return records;
    },
  },
  wallet: { limits: { topUpDaily: 1_000_000_000_000n } },
};

const SHARD = /^shard-(\d+)\.test\.ts$/;
const DIR = path.dirname(fileURLToPath(import.meta.url));

function shardCount(): number {
  const numbers = readdirSync(DIR)
    .map((name) => SHARD.exec(name)?.[1])
    .filter((n): n is string => n !== undefined)
    .map(Number)
    .sort((a, b) => a - b);
  numbers.forEach((n, i) => {
    if (n !== i + 1) throw new Error(`the invariant shard files must be numbered 1 to ${numbers.length} with none missing; found ${numbers.join(', ')}`);
  });
  return numbers.length;
}

const TOOL_SETUP_MS = 3_000;

export function dealtByTime(names: readonly string[], count: number): Map<string, number> | null {
  let times: Record<string, number> | undefined;
  try {
    times = (JSON.parse(readFileSync(path.join(DIR, '../../../.shard-durations.json'), 'utf8')) as { tools?: Record<string, number> }).tools;
  } catch {
    return null;
  }
  const known = Object.values(times ?? {}).filter((ms) => typeof ms === 'number' && ms > 0).sort((a, b) => a - b);
  if (known.length === 0) return null;
  const median = known[Math.floor(known.length / 2)] ?? 0;
  const ms = (name: string) => (times?.[name] ?? median) + TOOL_SETUP_MS;
  const order = names.map((name, index) => ({ name, index, ms: ms(name) })).sort((a, b) => b.ms - a.ms || a.index - b.index);
  const loads = Array.from({ length: count }, () => 0);
  const shardOf = new Map<string, number>();
  for (const tool of order) {
    let least = 0;
    for (let k = 1; k < count; k++) if ((loads[k] ?? 0) < (loads[least] ?? 0)) least = k;
    shardOf.set(tool.name, least);
    loads[least] = (loads[least] ?? 0) + tool.ms;
  }
  return shardOf;
}

export async function registeredTools() {
  const first = await boot(options);
  const { registry, client } = first;
  await first.close();
  const tools = Object.keys(client.ROUTES).sort().map((name) => {
    const tool = registry.get(name);
    if (!tool) throw new Error(`The server registers ${name} but the invariant suite has no fixture for it`);
    return tool;
  });
  for (const tool of registry.tools) {
    if (!client.ROUTES[tool.name]) throw new Error(`The invariant fixture ${tool.name} is missing from the server`);
  }
  return { ...registry, tools };
}

export async function defineKnownGapsCheck(): Promise<void> {
  const registry = await registeredTools();
  const gaps = knownGaps();
  it('lists known gaps only for registered tools and invariants that apply to them', () => {
    for (const gap of gaps) {
      const tool = registry.get(gap.tool);
      expect(tool, `known-gaps.json names ${gap.tool}, which is not registered`).toBeDefined();
      const rule = INVARIANTS.find((candidate) => candidate.id === gap.invariant);
      expect(tool && rule?.applies(tool, registry), `${gap.invariant} does not apply to ${gap.tool}`).toBe(true);
    }
  });
}

export async function defineShard(fileUrl: string): Promise<void> {
  const file = path.basename(fileURLToPath(fileUrl));
  const match = SHARD.exec(file);
  if (!match?.[1] || path.dirname(fileURLToPath(fileUrl)) !== DIR) throw new Error(`${file} is not an invariant shard file`);
  const shard = Number(match[1]) - 1;
  const count = shardCount();
  const registry = await registeredTools();
  const gaps = knownGaps();
  const only = selection().tools;
  const tools = only ? registry.tools.filter((tool) => only.has(tool.name)) : registry.tools;
  const byTime = only ? null : dealtByTime(tools.map((tool) => tool.name), count);
  const falls = (name: string, index: number) => (byTime ? byTime.get(name) : index % count) === shard;
  if (only && !tools.some((tool, index) => falls(tool.name, index))) it.skip('no impacted tool falls to this shard', () => {});

  for (const [index, tool] of tools.entries()) {
    if (!falls(tool.name, index)) continue;
    describe(tool.name, () => {
      let h: Harness;
      beforeAll(async () => {
        h = await boot(options);
        await h.pools.admin.query("UPDATE accounts SET created_at = now() - interval '31 days' WHERE created_at > now() - interval '31 days'");
      });
      afterAll(async () => {
        await h.close();
      });
      for (const rule of INVARIANTS.filter((candidate) => candidate.applies(tool, registry))) {
        const gap = gaps.find((entry) => entry.tool === tool.name && entry.invariant === rule.id);
        if (!gap) {
          it(rule.title, async () => {
            await checkTool(h, rule.id, tool.name);
          });
        } else {
          it(`${rule.title}: still fails (known gap: ${gap.reason})`, async () => {
            const failure = await checkTool(h, rule.id, tool.name, gap.seed === undefined ? {} : { seed: gap.seed }).then(
              () => null,
              (error: unknown) => error,
            );
            expect(failure, `${tool.name} now keeps "${rule.id}". Remove its entry from tests/known-gaps.json`).not.toBeNull();
          });
        }
      }
    });
  }
}

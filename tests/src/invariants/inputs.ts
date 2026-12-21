// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { inputJsonSchema, type AnyTool } from '@mados/tools';
import fc from 'fast-check';
import type { Driver, Outcome } from '../drivers.ts';
import { arrange, property, withReferences, type CheckContext } from './checks.ts';
import { inputArbitrary } from './arbitrary.ts';
import { CheckFailure, describe, must, mustEqual, normalise } from './probe.ts';

type Input = Record<string, unknown>;
type JsonSchema = Record<string, unknown>;

interface Leaf {
  path: (string | number)[];
  schema: JsonSchema;
  value: unknown;
}

function resolve(schema: JsonSchema, root: JsonSchema): JsonSchema {
  const ref = schema['$ref'];
  if (typeof ref !== 'string' || !ref.startsWith('#/')) return schema;
  const found = ref
    .slice(2)
    .split('/')
    .reduce<unknown>((at, key) => (at !== null && typeof at === 'object' ? (at as JsonSchema)[key] : undefined), root);
  return found !== null && typeof found === 'object' ? resolve(found as JsonSchema, root) : schema;
}

const typeOfValue = (value: unknown): string =>
  value === null ? 'null' : Array.isArray(value) ? 'array' : typeof value === 'number' ? (Number.isInteger(value) ? 'integer' : 'number') : typeof value;

function typesOf(schema: JsonSchema): string[] {
  const type = schema['type'];
  return Array.isArray(type) ? (type as string[]) : typeof type === 'string' ? [type] : [];
}

function choose(schema: JsonSchema, value: unknown, root: JsonSchema): JsonSchema {
  const resolved = resolve(schema, root);
  for (const key of ['anyOf', 'oneOf']) {
    const choices = resolved[key];
    if (!Array.isArray(choices)) continue;
    const kind = typeOfValue(value);
    for (const choice of choices as JsonSchema[]) {
      const one = choose(choice, value, root);
      const types = typesOf(one);
      if (types.includes(kind) || (kind === 'integer' && types.includes('number')) || (types.length === 0 && kind === 'object' && 'properties' in one)) return one;
    }
  }
  return resolved;
}

function leaves(schema: JsonSchema, value: unknown, root: JsonSchema, path: (string | number)[] = []): Leaf[] {
  const at = choose(schema, value, root);
  if (Array.isArray(value)) {
    const items = at['items'];
    const item = items !== null && typeof items === 'object' && !Array.isArray(items) ? (items as JsonSchema) : {};
    return value.flatMap((entry, n) => leaves(item, entry, root, [...path, n]));
  }
  if (value !== null && typeof value === 'object') {
    const properties = (at['properties'] ?? {}) as Record<string, JsonSchema>;
    const extra = at['additionalProperties'];
    return Object.entries(value as Input).flatMap(([key, entry]) => {
      const sub = properties[key] ?? (extra !== null && typeof extra === 'object' ? (extra as JsonSchema) : {});
      return leaves(sub, entry, root, [...path, key]);
    });
  }
  return [{ path, schema: at, value }];
}

function withValue(input: Input, path: readonly (string | number)[], value: unknown): Input {
  const copy = structuredClone(input);
  let at: unknown = copy;
  path.forEach((key, n) => {
    if (n === path.length - 1) (at as Record<string | number, unknown>)[key] = value;
    else at = (at as Record<string | number, unknown>)[key];
  });
  return copy;
}

function namesField(outcome: Outcome, path: readonly (string | number)[]): boolean {
  if (outcome.ok || outcome.error.code !== 'invalid_input') return false;
  const wanted = path.map(String).join('.');
  return (outcome.error.fields ?? []).some((field) => field.path === '' || field.path === 'input' || field.path === wanted || wanted.startsWith(`${field.path}.`));
}

function some<T>(items: readonly T[], limit: number): T[] {
  if (items.length <= limit) return [...items];
  const step = items.length / limit;
  return Array.from({ length: limit }, (_, n) => items[Math.floor(n * step)] as T);
}

function drivers(ctx: CheckContext): Driver[] {
  const { h, probe, plan } = ctx;
  const owner = probe.owner(plan);
  const out = [owner.driver('rest'), owner.driver('cli')];
  if (plan.tool.principals.includes('connected-assistant')) out.push(h.assistant('Owner of Harbor', { subAccount: plan.place === 'sub-account' ? 'Acme' : null }).driver('mcp'));
  return out;
}

export async function textInput(ctx: CheckContext): Promise<void> {
  const { plan } = ctx;
  const { tool } = plan;
  const root = inputJsonSchema(tool);
  const surfaces = drivers(ctx);
  await property(ctx, inputArbitrary(tool), async (raw) => {
    const texts = leaves(root, raw, root).filter((leaf) => typeof leaf.value === 'string');
    for (const [n, leaf] of some(texts, 6).entries()) {
      const input = withValue(raw, leaf.path, `\u0000${leaf.value as string}`);
      for (const driver of n === 0 ? surfaces : surfaces.slice(0, 1)) {
        const outcome = await driver.call(tool.name, input);
        must(
          namesField(outcome, leaf.path),
          `${tool.name} over ${driver.surface} with a NUL character in ${leaf.path.join('.')} must be invalid_input naming that field, got ${describe(outcome)}`,
        );
      }
    }
  });
}

function boundsOf(schema: JsonSchema): { min: number; max: number } {
  const min = typeof schema['minimum'] === 'number' ? schema['minimum'] : Number.MIN_SAFE_INTEGER;
  const max = typeof schema['maximum'] === 'number' ? schema['maximum'] : Number.MAX_SAFE_INTEGER;
  const exclusiveMin = typeof schema['exclusiveMinimum'] === 'number' ? schema['exclusiveMinimum'] + 1 : -Infinity;
  const exclusiveMax = typeof schema['exclusiveMaximum'] === 'number' ? schema['exclusiveMaximum'] - 1 : Infinity;
  return { min: Math.max(min, exclusiveMin), max: Math.min(max, exclusiveMax) };
}

export async function numberBounds(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const root = await h.rust.harness('input-schema', { name: tool.name }) as JsonSchema;
  const owner = probe.owner(plan).driver('rest');
  await property(ctx, inputArbitrary(tool), async (raw) => {
    const integers = leaves(root, raw, root).filter((leaf) => typeof leaf.value === 'number' && typesOf(leaf.schema).includes('integer'));
    if (integers.length === 0) return;
    for (const leaf of some(integers, 6)) {
      const { min, max } = boundsOf(leaf.schema);
      for (const past of [max + 1, min - 1]) {
        if (!Number.isSafeInteger(past)) continue;
        const outcome = await owner.call(tool.name, withValue(raw, leaf.path, past));
        must(namesField(outcome, leaf.path), `${tool.name} with ${leaf.path.join('.')} = ${past}, past its bounds, must be invalid_input naming that field, got ${describe(outcome)}`);
      }
    }
    let object: Input | null;
    try {
      object = await arrange(probe, plan, [], raw);
    } catch (error) {
      if (error instanceof CheckFailure) return;
      throw error;
    }
    const input = withReferences(raw, plan, object);
    for (const leaf of some(integers, 6)) {
      const { min, max } = boundsOf(leaf.schema);
      for (const edge of [max, min]) {
        if (!Number.isSafeInteger(edge)) continue;
        const outcome = await owner.call(tool.name, withValue(input, leaf.path, edge));
        must(outcome.ok || outcome.error.code !== 'internal', `${tool.name} with ${leaf.path.join('.')} = ${edge}, inside its declared bounds, failed inside: ${describe(outcome)}`);
      }
    }
  });
}

function booleanFields(tool: AnyTool): string[] {
  const root = inputJsonSchema(tool);
  const properties = (root['properties'] ?? {}) as Record<string, JsonSchema>;
  return Object.entries(properties)
    .filter(([, schema]) => {
      const one = resolve(schema, root);
      const choices = [one, ...((one['anyOf'] ?? one['oneOf'] ?? []) as JsonSchema[]).map((c) => resolve(c, root))];
      return choices.some((c) => typesOf(c).includes('boolean'));
    })
    .map(([field]) => field);
}

export const takesBooleans = (tool: AnyTool): boolean => booleanFields(tool).length > 0;

const SIGNED_CLAIMS = /<signed (\{.*\})>$/;

function withoutRequestClaims(value: unknown): unknown {
  if (typeof value === 'string') {
    const match = SIGNED_CLAIMS.exec(value);
    if (!match?.[1]) return value;
    let claims: unknown;
    try {
      claims = JSON.parse(match[1]);
    } catch {
      return value;
    }
    if (claims === null || typeof claims !== 'object' || Array.isArray(claims) || !('r' in claims)) return value;
    const kept = Object.fromEntries(Object.entries(claims).filter(([key]) => key !== 'r' && key !== 'o'));
    return `${value.slice(0, match.index)}<signed ${JSON.stringify(kept)}>`;
  }
  if (Array.isArray(value)) return value.map(withoutRequestClaims);
  if (value !== null && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, withoutRequestClaims(entry)]));
  return value;
}

const comparable = (outcome: { ok: true; data: unknown } | { ok: false; error: { code: string } }) =>
  outcome.ok ? { ok: true, data: withoutRequestClaims(normalise(outcome.data)) } : { ok: false, code: outcome.error.code };

export async function booleanInput(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const fields = booleanFields(tool);
  const owner = probe.owner(plan);
  const tenant = await h.tenant('Owner of Harbor', plan.place === 'sub-account' ? 'Acme' : null);
  await property(ctx, fc.tuple(inputArbitrary(tool), fc.constantFrom(...fields)), async ([raw, field]) => {
    let object: Input | null;
    try {
      object = await arrange(probe, plan, [], raw);
    } catch (error) {
      if (error instanceof CheckFailure) object = null;
      else throw error;
    }
    const base = object ? withReferences(raw, plan, object) : raw;
    for (const value of [false, true]) {
      const input = { ...base, [field]: value };
      const direct = comparable(await h.runtime.run(tool.name, input, { tenant, surface: 'rest' }));
      for (const driver of [owner.driver('rest'), owner.driver('cli')]) {
        mustEqual(comparable(await driver.call(tool.name, input)), direct, `${tool.name} over ${driver.surface} with ${field} = ${String(value)} must answer as the same call with a real boolean`);
      }
    }
  });
}

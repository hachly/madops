// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Definition, Step, Trigger } from './types.ts';

export type Item = { id: string } & Record<string, unknown>;

export const SETTINGS = '';

export const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

export const itemsOf = (def: Definition): Map<string, Item> =>
  new Map<string, Item>([...[...def.steps, ...def.triggers].map((item) => [item.id, { ...item }] as const), [SETTINGS, { ...def.settings, id: SETTINGS }]]);

export function leadsTo(item: Item): string[] {
  const out: unknown[] = [item['next'], item['target'], item['start'], item['kind'] === 'loop' ? item['body'] : null];
  const branches = item['branches'];
  if (Array.isArray(branches)) for (const branch of branches as unknown[]) if (typeof branch === 'object' && branch !== null) out.push((branch as Record<string, unknown>)['next']);
  return out.filter((id): id is string => typeof id === 'string');
}

class Tangled extends Error {}

const branchesOf = (value: unknown): Item[] | null => (Array.isArray(value) && value.every((b: unknown) => typeof b === 'object' && b !== null && typeof (b as Item).id === 'string') ? (value as Item[]) : null);
const idsOf = (items: readonly Item[]) => items.map((item) => item.id);

function mergeItem(was: Item, theirs: Item, mine: Item, clash: () => void): Item {
  const out: Item = { ...theirs };
  const both = (key: string): unknown => {
    if (key === 'next' || key === 'start') throw new Tangled();
    if (key === 'branches') {
      const [w, t, m] = [branchesOf(was[key]), branchesOf(theirs[key]), branchesOf(mine[key])];
      if (w && t && m && same(idsOf(w), idsOf(t)) && same(idsOf(w), idsOf(m))) return w.map((branch, i) => mergeItem(branch, t[i] ?? branch, m[i] ?? branch, clash));
      throw new Tangled();
    }
    clash();
    return mine[key];
  };
  for (const key of new Set([...Object.keys(was), ...Object.keys(theirs), ...Object.keys(mine)])) {
    const value = same(mine[key], was[key]) || same(mine[key], theirs[key]) ? theirs[key] : same(theirs[key], was[key]) ? mine[key] : both(key);
    if (value === undefined) delete out[key];
    else out[key] = value;
  }
  return out;
}

export type Landed = ReadonlyMap<string, string | undefined>;

export interface Rebased {
  definition: Definition;
  clashes: Set<string>;
  taken: Set<string>;
}

export function rebase(base: Definition, theirs: Definition, edited: Definition, landed: Landed): Rebased | null {
  const [was, now, mine] = [itemsOf(base), itemsOf(theirs), itemsOf(edited)];
  for (const [id, sent] of landed) {
    const answered = now.get(id);
    const before = was.get(id);
    if (JSON.stringify(mine.get(id)) === sent) {
      if (answered) mine.set(id, answered);
      else mine.delete(id);
    }
    if (id === SETTINGS && answered && before && sent !== undefined) {
      const mineThen = JSON.parse(sent) as Item;
      was.set(id, { ...before, ...Object.fromEntries(Object.keys(mineThen).flatMap((key) => (same(mineThen[key], before[key]) ? [] : [[key, answered[key]]]))) });
    } else if (answered) was.set(id, answered);
    else was.delete(id);
  }
  const clashes = new Set<string>();
  const taken = new Set<string>();
  const missing = (items: ReadonlyMap<string, Item>) => new Set([...items.values()].flatMap(leadsTo).filter((id) => was.has(id) && !items.has(id)));
  const merged = new Map<string, Item>();
  try {
    for (const id of new Set([...now.keys(), ...mine.keys()])) {
      const [w, t, m] = [was.get(id), now.get(id), mine.get(id)];
      if (same(m, w) || same(m, t)) {
        if (t) merged.set(id, t);
        if (!same({ ...t, next: null }, { ...w, next: null })) taken.add(id);
      } else if (same(t, w)) {
        if (m) merged.set(id, m);
      } else if (w && t && m) merged.set(id, mergeItem(w, t, m, () => clashes.add(id)));
      else throw new Tangled();
    }
    const already = missing(now);
    for (const id of missing(merged)) if (!already.has(id)) throw new Tangled();
  } catch (error) {
    if (error instanceof Tangled) return null;
    throw error;
  }
  const kept = <T extends { id: string }>(theirItems: readonly T[], myItems: readonly T[]): T[] =>
    [...theirItems, ...myItems.filter((item) => !now.has(item.id))].flatMap((item) => (merged.has(item.id) ? [merged.get(item.id) as unknown as T] : []));
  const settings: Partial<Item> = { ...merged.get(SETTINGS) };
  delete settings.id;
  return { definition: { ...theirs, steps: kept<Step>(theirs.steps, edited.steps), triggers: kept<Trigger>(theirs.triggers, edited.triggers), settings }, clashes, taken };
}

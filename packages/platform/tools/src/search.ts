// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { native, type Catalogue } from '@mados/shared/native';
import type { AnyTool } from './define-tool.ts';

const STOP_WORDS = new Set([
  'a', 'an', 'and', 'are', 'as', 'at', 'be', 'by', 'can', 'did', 'do', 'does', 'for', 'from', 'had', 'has', 'have', 'how', 'i', 'in', 'into', 'is', 'it', 'its',
  'me', 'my', 'of', 'on', 'or', 'our', 'the', 'their', 'this', 'to', 'us', 'was', 'we', 'were', 'what', 'when', 'where', 'which', 'who', 'why', 'with', 'you',
]);

function plain(word: string): string {
  const w = word.toLowerCase();
  return w.length > 3 && w.endsWith('s') && !w.endsWith('ss') ? w.slice(0, -1) : w;
}

function root(word: string): string {
  const w = word.toLowerCase();
  for (const ending of ['ings', 'ing', 'ers', 'er', 'ies', 'ied', 'ed', 'es', 's']) {
    if (w.length - ending.length >= 4 && w.endsWith(ending) && !(ending === 's' && w.endsWith('ss'))) return w.slice(0, -ending.length);
  }
  return w;
}

function wordsOf(text: string): string[] {
  return [...new Set(text.split(/[^A-Za-z0-9]+/).filter(Boolean).map(plain))];
}

interface Wanted {
  exact: string;
  prefix: string | null;
}

function wantedOf(query: string): Wanted[] {
  const words = query.split(/[^A-Za-z0-9]+/).filter((word) => word.length > 0 && !STOP_WORDS.has(word.toLowerCase()));
  const seen = new Set<string>();
  const out: Wanted[] = [];
  for (const word of words) {
    const exact = plain(word);
    if (seen.has(exact)) continue;
    seen.add(exact);
    const start = root(word);
    out.push({ exact, prefix: start.length >= 4 ? start : null });
  }
  return out;
}

const has = (field: readonly string[], word: Wanted): boolean => field.some((w) => w === word.exact || (word.prefix !== null && w.startsWith(word.prefix)));

const FIELD_WEIGHTS = [4, 3, 2, 1] as const;

const phrase = (text: string): string => text.toLowerCase().split(/[^a-z0-9]+/).filter(Boolean).join(' ');

type Entry = { index: () => Catalogue; id: number };
const entries = new WeakMap<AnyTool, Entry>();

export function registerCatalogue(tools: readonly AnyTool[]): void {
  if (!native) return;
  const { Catalogue } = native;
  const descriptions = tools.map(({ name, title, description, askedAs }) => ({ name, title, description, askedAs }));
  let catalogue: Catalogue | undefined;
  const index = () => {
    if (!catalogue) {
      catalogue = new Catalogue(descriptions.map(({ name, title, description, askedAs }) => ({
        name, title, description, examples: (askedAs ?? []).join(' '), phrases: (askedAs ?? []).map(phrase),
      })));
      descriptions.length = 0;
    }
    return catalogue;
  };
  tools.forEach((tool, id) => entries.set(tool, { index, id }));
}

function selection(tools: readonly AnyTool[]): { index: Catalogue; ids: Uint32Array } | null {
  const first = tools[0];
  const group = first && entries.get(first);
  if (!group) return null;
  const ids = new Uint32Array(tools.length);
  for (const [i, tool] of tools.entries()) {
    const entry = entries.get(tool);
    if (entry?.index !== group.index) return null;
    ids[i] = entry.id;
  }
  return { index: group.index(), ids };
}

export function distances(tools: readonly AnyTool[], name: string): Uint32Array | undefined {
  const selected = selection(tools);
  if (!selected) return;
  const query = new Uint16Array(name.length);
  for (let i = 0; i < name.length; i++) query[i] = name.charCodeAt(i);
  return selected.index.distances(selected.ids, query);
}

function scoresOf(tools: readonly AnyTool[], wanted: Wanted[], asked: string): ArrayLike<number> {
  const selected = selection(tools);
  if (selected) {
    const rarity = new Float64Array(tools.length + 1);
    for (let i = 0; i < rarity.length; i++) rarity[i] = Math.log((tools.length + 1) / (i + 1)) + 0.1;
    return selected.index.scores(selected.ids, wanted.map((word) => word.exact), wanted.map((word) => word.prefix ?? ''), asked, rarity);
  }
  const indexed = tools.map((tool) => ({ tool, fields: [(tool.askedAs ?? []).join(' '), tool.name, tool.title, tool.description].map(wordsOf) }));
  const rarity = wanted.map((word) => {
    const holding = indexed.filter(({ fields }) => fields.some((field) => has(field, word))).length;
    return Math.log((indexed.length + 1) / (holding + 1)) + 0.1;
  });
  return indexed.map(({ tool, fields }) => {
    let score = asked !== '' && (tool.askedAs ?? []).some((said) => phrase(said) === asked) ? 1_000 : 0;
    for (const [n, word] of wanted.entries()) {
      const at = fields.findIndex((field) => has(field, word));
      if (at !== -1) score += (FIELD_WEIGHTS[at] ?? 1) * (rarity[n] ?? 0);
    }
    return score;
  });
}

export function searchTools(tools: readonly AnyTool[], query: string, limit = 10): AnyTool[] {
  const wanted = wantedOf(query);
  const asked = phrase(query);
  if (wanted.length === 0 && asked === '') return [];
  const scores = scoresOf(tools, wanted, asked);
  return tools
    .map((tool, i) => ({ tool, score: scores[i] ?? 0 }))
    .filter((entry) => entry.score > 0)
    .sort((a, b) => b.score - a.score || a.tool.name.localeCompare(b.tool.name))
    .slice(0, Math.min(Math.max(Math.trunc(limit), 1), 50))
    .map((entry) => entry.tool);
}

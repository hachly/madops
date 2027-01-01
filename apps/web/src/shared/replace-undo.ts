// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface Replaced {
  before: unknown;
  after: unknown;
}

export interface BlockWords<B> {
  same: (a: B, b: B) => boolean;
  words: (block: B) => string | null;
  cut: (block: B, from: number, to: number) => B;
}

type Span = { from: number; to: number };

const EDGE = /[\s.,;:!?()]/;

function typedInto(was: string, is: string): Span | 'nothing' | null {
  if (was.startsWith(is) || was.endsWith(is)) return 'nothing';
  if (is.startsWith(was)) return { from: was.length, to: is.length };
  if (is.endsWith(was)) return { from: 0, to: is.length - was.length };
  const [short, long] = was.length < is.length ? [was, is] : [is, was];
  const extra = long.length - short.length;
  let from = 0;
  while (from < short.length && short[from] === long[from]) from++;
  let end = 0;
  while (end < short.length && short.at(-1 - end) === long.at(-1 - end)) end++;
  for (; from >= short.length - end; from--) {
    if (extra > 0 && (EDGE.test(short[from - 1] ?? ' ') || EDGE.test(short[from] ?? ' '))) return long === is ? { from, to: from + extra } : 'nothing';
  }
  return null;
}

export function takenBack<B>(before: readonly B[], after: readonly B[], now: readonly B[], { same, words, cut }: BlockWords<B>): B[] {
  const left = [...after];
  const known = now.map((block) => {
    const at = left.findIndex((one) => same(one, block));
    if (at >= 0) left.splice(at, 1);
    return at >= 0;
  });
  const old = [...before];
  const front: B[] = [];
  const end: B[] = [];
  let met = false;
  now.forEach((block, i) => {
    if (known[i]) {
      met = true;
      return;
    }
    const said = words(block);
    if (said?.trim() === '') return;
    if (said === null) {
      const at = left.findIndex((one) => words(one) === null);
      const swapped = at < 0 ? -1 : old.findIndex((one) => same(one, left[at] as B));
      if (at >= 0) left.splice(at, 1);
      if (swapped >= 0) old[swapped] = block;
      else (met ? end : front).push(block);
      return;
    }
    for (const [at, one] of left.entries()) {
      const own = words(one) ?? '';
      const typed = own.trim() === '' ? null : typedInto(own, said);
      if (typed === null) continue;
      left.splice(at, 1);
      if (typed !== 'nothing' && said.slice(typed.from, typed.to).trim() !== '') (met || typed.from > 0 ? end : front).push(cut(block, typed.from, typed.to));
      met = true;
      return;
    }
    (met ? end : front).push(block);
  });
  if (!met && before.every((one) => now.some((block) => same(one, block)))) return [...now];
  return met ? [...front, ...old, ...end] : [...old, ...front, ...end];
}

const LINES: BlockWords<string> = { same: (a, b) => a === b, words: (line) => line, cut: (line, from, to) => line.slice(from, to).trim() };
const joined = (a: string, b: string) => (/\S$/.test(a) && /^[^\s.,;:!?]/.test(b) ? `${a} ${b}` : `${a}${b}`);

export function textTakenBack(before: string, after: string, now: string): string {
  if (now.startsWith(after)) return joined(before, now.slice(after.length));
  if (now.endsWith(after)) return joined(now.slice(0, now.length - after.length), before);
  return takenBack(before.split('\n'), after.split('\n'), now.split('\n'), LINES).join('\n');
}

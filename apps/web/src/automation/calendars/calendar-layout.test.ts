// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { bookingLines, place, sideBySide, type Placed } from './calendar-layout.ts';

function slot(key: string, from: number, to: number): Placed<string> {
  return { key, from, to, date: '2026-10-25', item: key };
}

it('reuses a finished column and fills only columns free for the whole booking', () => {
  const slots = sideBySide([
    slot('c', 540, 570), slot('b', 540, 630), slot('a', 540, 720),
    slot('d', 570, 605), slot('e', 630, 660), slot('f', 720, 780),
  ]);
  expect(slots.map(({ key, x, width }) => [key, x, width])).toEqual([
    ['a', 0, 1 / 3], ['b', 1 / 3, 1 / 3], ['c', 2 / 3, 1 / 3],
    ['d', 2 / 3, 1 / 3], ['e', 1 / 3, 2 / 3], ['f', 0, 1],
  ]);
});

it('stacks staggered starts over the highest surviving layer and clips at the first overlap', () => {
  const slots = sideBySide([
    slot('a', 540, 630), slot('b', 570, 600), slot('c', 600, 660),
    slot('d', 630, 690), slot('e', 690, 720),
  ]);
  expect(slots.map(({ key, layer, coveredFrom }) => [key, layer, coveredFrom])).toEqual([
    ['a', 0, 570], ['b', 1, null], ['c', 1, 630], ['d', 2, null], ['e', 0, null],
  ]);
});

it('resolves repeated times within a single time zone and keeps a visible span across the end of daylight saving', () => {
  const spans = [
    { key: 'b', start: '2026-10-25T00:45:00Z', end: '2026-10-25T01:15:00Z' },
    { key: 'a', start: '2026-10-25T00:45:00Z', end: '2026-10-25T01:15:00Z' },
  ];
  const project = (zone: string) => sideBySide(place(spans, s => s.key, s => s, zone)).map(({ key, from, to, x }) => [key, from, to, x]);
  expect(project('Europe/London')).toEqual([['a', 105, 120, 0], ['b', 105, 120, 0.5]]);
  expect(project('UTC')).toEqual([['a', 45, 75, 0], ['b', 45, 75, 0.5]]);
});

it('fits staff names on a fourth line only when the visible part is tall enough', () => {
  expect([15, 30, 45, 51, 52, 60].map(bookingLines)).toEqual([1, 2, 3, 3, 4, 4]);
  const stacked = sideBySide([slot('a', 540, 600), slot('b', 570, 630)]);
  expect(stacked.map(({ from, to, coveredFrom }) => bookingLines((coveredFrom ?? to) - from))).toEqual([2, 4]);
});

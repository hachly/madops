// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, renameSync, writeFileSync } from 'node:fs';
import assert from 'node:assert/strict';

interface Data {
  type: string;
  languages: Record<number, string>;
  ngrams: Record<string, Record<number, number>>;
}

// Repack the installed ELD small model without evaluating its object graph at request time.
const entry = import.meta.resolve('eld/small');
const { ngramsData } = await import(new URL('../ngrams/small.js', entry).href) as { ngramsData: Data };
const { dictionary } = await import(new URL('../dictionary.js', entry).href) as { dictionary: string[] };
const { avgScore } = await import(new URL('../avgScore.js', entry).href) as { avgScore: Record<string, number> };
const { separators } = await import(new URL('../regexPatterns.js', entry).href) as { separators: RegExp };
assert.equal(ngramsData.type, 'S60');
assert.equal(separators.flags, 'gu');
const languages = Object.values(ngramsData.languages);
const averages = languages.map((name) => {
  const score = avgScore[name];
  assert.ok(score !== undefined && score > 0.1 && score < 1);
  return score;
});
assert.equal(languages.length, 60);
assert.equal(dictionary.length, 256);

const decode = new Map(dictionary.map((ch, i) => [ch, i]));
decode.set(' ', 32);
const encode = dictionary.map((ch, index) => index < 128 ? index : (decode.get(ch) ?? index));
const entries = Object.entries(ngramsData.ngrams);
assert.ok(entries.length > 0);
const scores: number[] = [];
const index = entries.map(([word, weights]) => {
  const key = Buffer.alloc(6);
  assert.ok(word.length > 0 && word.length <= key.length);
  for (let i = 0; i < word.length; i++) {
    const byte = decode.get(word.charAt(i));
    assert.ok(byte !== undefined && byte > 0 && byte < 256);
    key[i] = byte;
  }
  return { key, weights };
}).sort((a, b) => Buffer.compare(a.key, b.key));

const rows = Buffer.alloc(10 * index.length);
for (const [i, { key, weights }] of index.entries()) {
  key.copy(rows, i * 10);
  rows.writeUInt32LE(scores.length, i * 10 + 6);
  for (const [lang, score] of Object.entries(weights)) {
    assert.ok(Number(lang) >= 0 && Number(lang) < languages.length && Number.isInteger(score) && score >= 0 && score < 256);
    scores.push(Number(lang), score);
  }
}
const meta = Buffer.from(JSON.stringify({
  source: 'ELD small, Copyright 2023 Nito T.M., Apache-2.0, converted to indexed bytes',
  languages, averages, separator: separators.source, flags: separators.flags, length: rows.length,
}) + '\n');
const dir = new URL('./dist/', import.meta.url);
mkdirSync(dir, { recursive: true });
const tmp = new URL(`language-${process.pid}.bin`, dir);
writeFileSync(tmp, Buffer.concat([meta, Buffer.from(encode), rows, Buffer.from(scores)]));
renameSync(tmp, new URL('language.bin', dir));

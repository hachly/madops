// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { brotliDecompressSync, gunzipSync } from 'node:zlib';
import { expect, it } from 'vitest';
import { native } from './native.ts';

it.runIf(native !== null)('negotiates lossless compression for JSON responses', async () => {
  if (!native) throw new Error('Native runtime unavailable');
  const json = JSON.stringify({ results: Array.from({ length: 100 }, (_, n) => ({ n, title: 'Example 🌐' })) });
  for (const [accept, encoding] of [['gzip, br', 'br'], ['br;q=0, gzip', 'gzip']] as const) {
    const result = await native.encodeJson(json, accept);
    if (!result) throw new Error('Expected compression');
    expect(result.encoding).toBe(encoding);
    const decode = encoding === 'br' ? brotliDecompressSync : gunzipSync;
    expect(decode(result.data).toString('utf8')).toBe(json);
  }
  expect(await native.encodeJson(json, 'identity, br;q=0.5')).toBeNull();
  expect(await native.encodeJson('{}', 'gzip')).toBeNull();
});

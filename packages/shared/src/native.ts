// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { existsSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

export interface CatalogueDocument {
  name: string;
  title: string;
  description: string;
  examples: string;
  phrases: string[];
}

export interface Catalogue {
  scores(ids: Uint32Array, terms: string[], prefixes: string[], phrase: string, rarity: Float64Array): Float64Array;
  distances(ids: Uint32Array, query: Uint16Array): Uint32Array;
}

export interface AssetInfo {
  encoding: 'br' | 'gzip';
  length: number;
}

interface Assets {
  get(pathname: string, accept: string): EncodedAsset | null;
  describe(pathname: string, accept: string): AssetInfo | null;
}

export interface EncodedAsset {
  encoding: 'br' | 'gzip';
  data: Buffer<ArrayBuffer>;
}

interface Native {
  packAssets(directory: string): void;
  Assets: new (directory: string) => Assets;
  Catalogue: new (documents: CatalogueDocument[]) => Catalogue;
}

function load(): Native | null {
  const mode = process.env['MADOS_NATIVE'];
  if (mode === 'off') return null;
  const file = fileURLToPath(new URL('../native/dist/madops.node', import.meta.url));
  if (mode !== 'required' && !existsSync(file)) return null;
  let addon: Native & { NATIVE_API_VERSION?: number };
  try {
    addon = createRequire(import.meta.url)(file) as typeof addon;
  } catch (error) {
    if (mode !== 'required' && (error as NodeJS.ErrnoException).code === 'ERR_DLOPEN_FAILED') return null;
    throw error;
  }
  if (addon.NATIVE_API_VERSION === 1) return addon;
  if (mode === 'required') throw new Error('The native runtime is out of date. Run pnpm native:build and restart.');
  return null;
}

export const native = load();

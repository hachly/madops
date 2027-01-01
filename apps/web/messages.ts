// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { normalizePath, type Plugin } from 'vite';

const src = fileURLToPath(new URL('./src', import.meta.url));
const entries = join(src, 'locales/en');
type Messages = Record<string, string>;
type Owners = Map<string, Set<string>>;
const SHARED_AT = 10;

function claim(map: Owners, key: string, file: string): void {
  const owners = map.get(key) ?? new Set<string>();
  owners.add(file);
  map.set(key, owners);
}

export function screenMessages(): Plugin {
  const shared = new Map<string, Messages>();
  const screens = new Map<string, Messages>();
  return {
    name: 'screen-messages',
    apply: 'build',
    enforce: 'pre',
    buildStart() {
      shared.clear();
      screens.clear();
      const owners: Owners = new Map();
      const patterns: Owners = new Map();
      const endings: Owners = new Map();
      for (const name of readdirSync(src, { recursive: true, encoding: 'utf8' })) {
        if (!/\.tsx?$/.test(name) || name.endsWith('.generated.ts') || name.endsWith('.test.ts')) continue;
        const file = normalizePath(join(src, name));
        const source = readFileSync(file, 'utf8');
        for (const [, key] of source.matchAll(/['"`]([\w-]+\.[\w.-]+)['"`]/g)) if (key) claim(owners, key, file);
        for (const [, prefix] of source.matchAll(/`([\w-]+\.[\w.-]*)\$\{/g)) if (prefix) claim(patterns, prefix, file);
        for (const [, ending] of source.matchAll(/`\$\{[^{}`]+\}\.([\w.-]+)`/g)) if (ending) claim(endings, ending, file);
      }
      for (const name of readdirSync(entries)) {
        if (!name.endsWith('.json')) continue;
        const file = normalizePath(join(entries, name));
        const words = JSON.parse(readFileSync(file, 'utf8')) as Messages;
        const common: Messages = {};
        shared.set(file, common);
        for (const [key, value] of Object.entries(words)) {
          const files = new Set(owners.get(key));
          for (let i = key.indexOf('.') + 1; i < key.length; i++) {
            const prefix = key.slice(0, i);
            patterns.get(prefix)?.forEach(file => files.add(file));
            if (key[i] === '.') owners.get(prefix)?.forEach(file => files.add(file));
          }
          if (files.size) for (let i = key.indexOf('.'); i > 0; i = key.indexOf('.', i + 1)) endings.get(key.slice(i + 1))?.forEach((file) => files.add(file));
          if (!files.size || files.size >= SHARED_AT) common[key] = value;
          else for (const owner of files) {
            const own = screens.get(owner) ?? {};
            own[key] = value;
            screens.set(owner, own);
          }
        }
      }
    },
    transform(code, id) {
      const common = shared.get(id);
      if (common) return { code: JSON.stringify(common), map: null };
      const own = screens.get(id);
      if (own) return { code: code + "\nimport { english } from '/src/i18n/english.ts';\nObject.assign(english, " + JSON.stringify(own) + ');\n', map: null };
      return null;
    },
  };
}

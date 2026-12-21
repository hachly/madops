// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';

export const APP_ROUTES_FILE = 'crates/base/core/src/app_routes.rs';

function callBody(text: string, open: number): string {
  let depth = 0;
  for (let i = open; i < text.length; i++) {
    const c = text[i];
    if (c === '(' || c === '{' || c === '[') depth++;
    else if (c === ')' || c === '}' || c === ']') {
      depth--;
      if (depth === 0) return text.slice(open, i + 1);
    }
  }
  return text.slice(open);
}

function filesUnder(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const full = path.join(dir, name);
    return statSync(full).isDirectory() ? filesUnder(full) : /\.tsx?$/.test(name) ? [full] : [];
  });
}

export function appRoutes(root: string): string[] {
  const src = path.join(root, 'apps/web/src');
  type Def = { parent: string | null; path: string; file: string };
  const defs = new Map<string, Def[]>();
  for (const file of filesUnder(src)) {
    const text = readFileSync(file, 'utf8');
    const alias = /const parent = \(\) => (\w+);/.exec(text)?.[1] ?? null;
    for (const m of text.matchAll(/(?:const|let) (\w+) = (createRoute|createRootRoute)\(/g)) {
      const body = callBody(text, (m.index ?? 0) + m[0].length - 1);
      const parentText = /getParentRoute: (?:\(\) => )?(\w+)/.exec(body)?.[1] ?? null;
      const parent = parentText === 'parent' ? alias : parentText;
      const own = /\bpath: '([^']*)'/.exec(body)?.[1] ?? '';
      const list = defs.get(m[1] ?? '') ?? [];
      list.push({ parent: m[2] === 'createRootRoute' ? null : parent, path: own, file });
      defs.set(m[1] ?? '', list);
    }
  }
  const find = (name: string, from: string): Def | undefined => {
    const list = defs.get(name) ?? [];
    return list.find((d) => d.file === from) ?? (list.length === 1 ? list[0] : undefined);
  };
  const fullPath = (def: Def, depth = 0): string | null => {
    if (def.parent === null) return '';
    const parent = find(def.parent, def.file);
    if (!parent || depth > 10) return null;
    const above = fullPath(parent, depth + 1);
    if (above === null) return null;
    const joined = `${above}/${def.path.replace(/^\//, '')}`.replace(/\/+$/, '');
    return joined === '' ? '/' : joined;
  };
  const sections = (file: string, pattern: RegExp) => [...readFileSync(path.join(src, file), 'utf8').matchAll(pattern)].map((m) => m[1] ?? '');
  const subSections = readdirSync(src).flatMap((area) => {
    try {
      return sections(`${area}/area.tsx`, /\{ id: '([a-z0-9-]+)', group: '/g);
    } catch {
      return [];
    }
  });
  const agencySections = sections('account/agency-settings.tsx', /\{ id: '([a-z0-9-]+)', icon/g);
  const out = new Set<string>();
  for (const list of defs.values()) {
    for (const def of list) {
      const full = fullPath(def);
      if (full === null || full === '' || full === '/s/$subAccountId/$module') continue;
      if (full === '/s/$subAccountId/settings/$section') for (const id of subSections) out.add(`/s/$subAccountId/settings/${id}`);
      else if (full === '/agency/settings/$section') for (const id of agencySections) out.add(`/agency/settings/${id}`);
      else out.add(full);
    }
  }
  return [...out].sort();
}

export function appRoutesFile(routes: readonly string[]): string {
  return [
    '// Copyright (c) 2026 Hachly Limited and contributors',
    '// SPDX-License-Identifier: AGPL-3.0-only',
    '// Additional terms: see LICENSE-EXCEPTION.md and NOTICE',
    '',
    `pub const APP_ROUTES: [&str; ${routes.length}] = [`,
    ...routes.map((route) => `    ${JSON.stringify(route)},`),
    '];',
    '',
  ].join('\n');
}

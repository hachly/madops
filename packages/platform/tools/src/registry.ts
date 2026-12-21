// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AnyTool } from './define-tool.ts';
import { rememberToolNames } from './generators/mcp-shape.ts';
import { hiddenFrom } from './hidden.ts';
import { type PrincipalKind } from './shared-shapes.ts';
import { distances, registerCatalogue, searchTools } from './search.ts';


export interface Registry {
  readonly tools: readonly AnyTool[];
  get(name: string): AnyTool | undefined;
  closest(name: string, limit?: number, kind?: PrincipalKind | null): string[];
  search(query: string, limit?: number, kind?: PrincipalKind | null): AnyTool[];
}

export function indexTools(tools: readonly AnyTool[]): Registry {
  rememberToolNames(tools.map((tool) => tool.name));
  const byName = new Map<string, AnyTool>();
  const problems: string[] = [];
  for (const tool of tools) {
    if (byName.has(tool.name)) problems.push(`${tool.name}: registered twice`);
    byName.set(tool.name, tool);
  }
  if (problems.length) throw new Error(`Invalid tool definitions:\n- ${problems.join('\n- ')}`);
  const catalogue = [...byName.keys()].sort().map((name) => byName.get(name)).filter((tool) => tool !== undefined);
  registerCatalogue(catalogue);
  const findable = (kind: PrincipalKind | null | undefined) => (kind === undefined ? catalogue : catalogue.filter((tool) => !hiddenFrom(tool, kind)));
  return {
    tools: catalogue,
    get: (name) => byName.get(name),
    closest(name, limit = 3, kind) {
      const selected = findable(kind);
      const units = distances(selected, name);
      return selected
        .map(({ name: candidate }, i) => ({ candidate, distance: units?.[i] ?? editDistance(name, candidate) }))
        .sort((a, b) => a.distance - b.distance || a.candidate.localeCompare(b.candidate))
        .slice(0, limit)
        .map((entry) => entry.candidate);
    },
    search: (query, limit = 10, kind) => searchTools(findable(kind), query, limit),
  };
}
function editDistance(a: string, b: string): number {
  let previous = Array.from({ length: b.length + 1 }, (_, index) => index);
  for (let i = 1; i <= a.length; i++) {
    const current = [i];
    for (let j = 1; j <= b.length; j++) {
      const substitution = (previous[j - 1] ?? 0) + (a[i - 1] === b[j - 1] ? 0 : 1);
      current[j] = Math.min((previous[j] ?? 0) + 1, (current[j - 1] ?? 0) + 1, substitution);
    }
    previous = current;
  }
  return previous[b.length] ?? 0;
}

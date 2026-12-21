// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AnyTool } from './define-tool.ts';
import type { PrincipalKind } from './shared-shapes.ts';

const OWN: ReadonlySet<PrincipalKind> = new Set<PrincipalKind>(['operator', 'system']);

export function internalTool(tool: Pick<AnyTool, 'principals'>): boolean {
  return tool.principals.every((kind) => OWN.has(kind));
}

export function hiddenFrom(tool: Pick<AnyTool, 'principals'>, kind: PrincipalKind | null): boolean {
  return internalTool(tool) && (kind === null || !tool.principals.includes(kind));
}

export function answersAsMissing(tool: Pick<AnyTool, 'principals' | 'nestedIn'>, kind: PrincipalKind | null): boolean {
  return tool.nestedIn === undefined && hiddenFrom(tool, kind);
}

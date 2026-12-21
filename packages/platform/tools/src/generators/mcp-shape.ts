// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export function mcpName(toolName: string): string {
  return toolName.replace(/[.-]/g, '_');
}

const BY_MCP_NAME = new Map<string, string>();

export function rememberToolNames(names: readonly string[]): void {
  for (const name of names) BY_MCP_NAME.set(mcpName(name), name);
}

export const SAID_ONCE: readonly (readonly [string, string])[] = [
  ['email', 'emails'],
  ['phone', 'phones'],
];

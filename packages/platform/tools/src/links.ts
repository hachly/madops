// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { signClaims } from './signed.ts';

export const TOOL_LINK_PATH = '/l/';

export interface ToolLink {
  tool: string;
  input: Record<string, unknown>;
  subAccountId: string | null;
  expiresAt: number;
}

export function toolLinkPath(key: string | Buffer, link: ToolLink): string {
  return `${TOOL_LINK_PATH}${signClaims(key, { t: link.tool, i: link.input, s: link.subAccountId, x: link.expiresAt })}`;
}

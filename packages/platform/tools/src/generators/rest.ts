// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AnyTool } from '../define-tool.ts';
import { changes } from '../define-tool.ts';

export interface RestRoute {
  method: 'GET' | 'POST';
  path: string;
}

export function restRoute(tool: AnyTool): RestRoute {
  return { method: changes(tool) ? 'POST' : 'GET', path: `/${tool.name.split('.').join('/')}` };
}

export const OPERATION_ID_HEADER = 'Operation-Id';
export const SUB_ACCOUNT_HEADER = 'Sub-Account-Id';
export const VISITOR_SESSION_HEADER = 'Visitor-Session';

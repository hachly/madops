// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { SIGNED_OUT } from '@mados/shared';

export const ERROR_STATUS = {
  invalid_input: 400,
  unauthenticated: 401,
  forbidden: 403,
  approval_required: 403,
  closed_to_surface: 403,
  not_found: 404,
  unknown_tool: 404,
  operation_conflict: 409,
  operation_in_progress: 409,
  quota_exceeded: 429,
  internal: 500,
} as const;

export type ErrorCode = keyof typeof ERROR_STATUS;

export interface FieldProblem {
  path: string;
  message: string;
}

export interface ToolErrorBody {
  code: ErrorCode;
  reason?: string;
  message: string;
  fields?: FieldProblem[];
  suggestions?: string[];
  next?: string;
  approval?: { id: string; url?: string; kind?: string };
  retryAfterSeconds?: number;
  stoppedOutside?: { tool: string; never: string | null };
  waitsFor?: { kind: string; id: string };
  setup?: true;
  standing?: AccountStanding;
}

export type AccountStanding = { kind: 'account-suspended'; why: 'unpaid' | 'plan-ended' } | { kind: 'service-unavailable' } | { kind: 'account-closed' };

export const UNAUTHENTICATED: ToolErrorBody = {
  code: 'unauthenticated',
  message: SIGNED_OUT,
};

export type KeyEnded = 'revoked' | 'expired';

export class ToolError extends Error {
  readonly body: ToolErrorBody;

  constructor(body: ToolErrorBody) {
    super(body.message);
    this.name = 'ToolError';
    this.body = body;
  }

  get status(): number {
    return ERROR_STATUS[this.body.code];
  }
}

export function httpStatus(code: ErrorCode): number {
  return ERROR_STATUS[code];
}

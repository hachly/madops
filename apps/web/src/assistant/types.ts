// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolOutput } from '../api/tools.generated.ts';

export interface CostEstimate {
  amountMicros: number;
  currency: string;
  description: string;
}

export interface PreviewCard {
  id: string;
  status: 'open' | 'confirmed' | 'dismissed';
  tool: string;
  input: unknown;
  summary: string;
  words: Omit<ToolOutput<'approvals.describe'>['described'][number], 'key'> | null;
  reason: string | null;
  recordIds: string[];
  recipients: { name: string; address: string }[];
  cost: CostEstimate | null;
  objectId: string | null;
}

export interface AudioFile {
  name: string;
  contentType: string;
  contentBase64: string;
}

export type MessageStatus = 'done' | 'working' | 'stopped';

export interface Step {
  tool: string;
  ok: boolean;
  error: string | null;
  entryId: string | null;
  objectId?: string | null;
  name?: string | null;
  kind?: string | null;
  repaired?: boolean;
  signInPage?: string | null;
  sent?: { to: string[]; problem: string | null } | null;
}

export type GoogleAnswer = NonNullable<ToolOutput<'assistant.chats.get'>['messages'][number]['groundedAnswers']>[number];

export interface Turn {
  groundedAnswers?: GoogleAnswer[];
  id: string;
  role: 'user' | 'assistant';
  status: MessageStatus;
  text: string;
  refusal?: string | null | undefined;
  spoken: boolean;
  previews: PreviewCard[];
  steps: Step[];
}

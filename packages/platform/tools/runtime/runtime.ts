// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type BusinessEventInput, type ChangeLine } from '@mados/outbox';
import { INTERNAL_AGENTS } from '@mados/shared';
import type { ClientBase } from 'pg';
import type { CallResult, ClientPlace, CostEstimate, SensitiveKind, Surface, ToolContext, VerifiedEvent } from '../src/define-tool.ts';
import type { Registry } from '../src/registry.ts';
import type { TenantContext } from '../src/shared-shapes.ts';

export { INTERNAL_AGENTS };

export const DERIVED_REPLAY_NOTE =
  'This call matched one made in the last 10 minutes with the same input, so it was not done again and the saved result is returned. To do it again on purpose, call again with a new operation_id.';

export interface CallOptions {
  visitorFieldKeys?: readonly string[];
  tenant: TenantContext;
  surface: Surface;
  operationId?: unknown;
  readExportPage?: true;
  ourPrices?: true;
  approvalId?: string | undefined;
  auto?: true;
  clientAddress?: string | null | undefined;
  clientPlace?: ClientPlace | null | undefined;
  visitorPage?: ToolContext['visitorPage'];
  clientAgent?: string | null | undefined;
  origin?: string | null | undefined;
  beforeRelease?: (db: ClientBase, data: unknown, counted?: ReadonlyMap<string, number>) => Promise<void>;
  job?: { entryId: string; startedBy: string; approved?: true };
  partOf?: { tool: string; entryId: string };
  sensitive?: { kind: SensitiveKind; reason: string };
}

export type { CallResult };

export interface KeptInboundEvent {
  v: 1;
  tool: string;
  input: unknown;
  verified: VerifiedEvent;
  surface: Surface;
  at: string;
}

export interface InboundArchive {
  keep(event: KeptInboundEvent): Promise<void>;
  open(message: unknown): KeptInboundEvent | null;
}

export interface BatchCall {
  name: string;
  input: unknown;
  operationId?: unknown;
  approvalId?: string | undefined;
  beforeRelease?: (db: ClientBase, data: unknown, counted?: ReadonlyMap<string, number>) => Promise<void>;
  walletRefused?: WalletRefusal;
  forApproval?: string;
}

export interface WalletRefusal {
  reason: string;
  message: string;
  item: string;
  units: number;
  subAccountId: string | null;
}

export interface BatchOptions {
  tenant: TenantContext;
  surface: Surface;
}

export interface Runtime {
  readonly registry: Registry;
  now(): number;
  run(name: string, input: unknown, options: CallOptions): Promise<CallResult>;
  runBatch(calls: readonly BatchCall[], options: BatchOptions): Promise<CallResult[]>;
  logStanding(input: { tenant: TenantContext; tool: string; entryId: string; line: ChangeLine; events?: readonly BusinessEventInput[] }): Promise<'logged' | 'there'>;
  estimate(name: string, input: unknown): CostEstimate | null;
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type HeldHosts } from './hold.ts';

export interface CodeLimits {
  timeMs: number;
  memoryBytes: number;
  heapMb: number;
  outputBytes: number;
  printLines: number;
  printBytes: number;
  lineBytes: number;
  errorBytes: number;
  responseBytes: number;
  requestBytes: number;
  fetchesAtOnce: number;
  fetchesWaiting: number;
  pollMs: number;
}

export interface CodeRun {
  tenant: string;
  source: string;
  inputs: Record<string, unknown>;
  sharedInputs?: Readonly<Record<string, Uint8Array>>;
  nodeThreads?: false;
  secrets: Record<string, string>;
  reach: HeldHosts;
  callTool(name: string, input: unknown, stopped: AbortSignal): Promise<unknown>;
  limits?: Partial<CodeLimits>;
}

export interface CodeRunResult {
  ok: boolean;
  outputs: Record<string, unknown> | null;
  error: string | null;
  limit: 'time' | 'memory' | 'output' | null;
  printed: string[];
  refused: CodeRefusal[];
  cpuMs: number;
  wallMs: number;
  meteredMs: number;
}

export interface CodeRefusal {
  request: string;
  reason: string;
}

export interface CodeRuntime {
  run(run: CodeRun): Promise<CodeRunResult>;
  maxMeteredMs(limits?: Partial<CodeLimits>): number;
  close(): Promise<void>;
}

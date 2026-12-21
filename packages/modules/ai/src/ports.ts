// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface TokenUsage {
  input: number;
  output: number;
  cached?: number;
}

export interface ModelMessage {
  role: 'system' | 'user' | 'assistant' | 'tool';
  content: string;
}

export interface ModelToolSpec {
  name: string;
  description?: string;
  inputSchema?: unknown;
}

export interface ModelFile {
  name?: string;
  contentType: string;
  contentBase64: string;
}

export const MODEL_KINDS = ['text', 'image', 'transcribe', 'speech', 'embed', 'video'] as const;
export type ModelKind = (typeof MODEL_KINDS)[number];

export interface ModelRequest {
  requestId: string;
  kind?: ModelKind;
  model: string;
  region: string;
  messages: readonly ModelMessage[];
  tools?: readonly ModelToolSpec[];
  files?: readonly ModelFile[];
  apiKey?: string;
  subAccountId?: string;
  maxOutputTokens?: number;
  seconds?: number;
  voice?: string;
  responseSchema?: Record<string, unknown>;
  signal?: AbortSignal;
  thinking?: 'low';
}

export type ModelReply =
  | { kind: 'text'; text: string; usage: TokenUsage }
  | { kind: 'tool-calls'; calls: { id: string; tool: string; input: unknown; meta?: Record<string, unknown> }[]; text?: string; usage: TokenUsage }
  | { kind: 'image'; image: ModelFile; usage: TokenUsage }
  | { kind: 'transcript'; text: string; seconds: number; usage: TokenUsage }
  | { kind: 'speech'; audio: ModelFile; seconds: number; usage: TokenUsage }
  | { kind: 'video'; video: ModelFile; seconds: number; usage: TokenUsage }
  | { kind: 'embedding'; vectors: number[][]; usage: TokenUsage };

export interface ModelPort {
  readonly provider: string;
  readonly regions: readonly string[];
  generate(request: ModelRequest): Promise<ModelReply>;
  checkKey(apiKey: string): Promise<{ ok: true } | { ok: false; reason: string }>;
}

export type ModelFailure = 'unavailable' | 'timeout' | 'invalid_key' | 'rejected' | 'too_long';

export class ModelError extends Error {
  readonly code: ModelFailure;
  readonly ours: boolean;
  constructor(code: ModelFailure, message: string, ours = false) {
    super(message);
    this.name = 'ModelError';
    this.code = code;
    this.ours = ours;
  }
}

export function failureOf(error: unknown): ModelFailure | null {
  const code = error !== null && typeof error === 'object' ? (error as { code?: unknown }).code : undefined;
  return code === 'unavailable' || code === 'timeout' || code === 'invalid_key' || code === 'rejected' || code === 'too_long' ? code : null;
}

export interface SearchRequest {
  requestId: string;
  query: string;
  maxResults?: number;
  subAccountId?: string;
}

export interface SearchPage {
  url: string;
  title: string;
  snippet: string;
  text: string;
}

export interface SearchPort {
  readonly provider: string;
  search(request: SearchRequest): Promise<{ pages: SearchPage[] }>;
}

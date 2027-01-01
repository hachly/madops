// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ServerEvent } from '@livekit/agents/llm/openai_realtime/gpt_live_types';

export interface BackendUsage {
  model: string;
  responses: number;
  inputTokens: number;
  cachedInputTokens: number;
  cacheWriteTokens: number;
  outputTokens: number;
  reasoningTokens: number;
}

export interface LiveUsage {
  voice: { model: string; seconds: number; sessions: number; final: boolean };
  backend: BackendUsage[];
}

export class UsageMeter {
  readonly #voice: string;
  readonly #backend: string;
  readonly #seconds = new Map<string, number>();
  readonly #counted = new Set<string>();
  readonly #models = new Map<string, BackendUsage>();
  #session = '';
  #open = false;
  #dropped = false;

  constructor(voice: string, backend: string) {
    this.#voice = voice;
    this.#backend = backend;
  }

  take(event: ServerEvent): void {
    if (event.type === 'session.started') {
      this.dropped();
      this.#session = event.session?.id ?? `session ${this.#seconds.size + 1}`;
      this.#seconds.set(this.#session, 0);
      this.#open = true;
    } else if (event.type === 'session.usage.updated' || event.type === 'session.closed') {
      const seconds = event.usage?.seconds;
      if (seconds !== undefined && Number.isFinite(seconds)) this.#seconds.set(this.#session, Math.max(seconds, this.#seconds.get(this.#session) ?? 0));
      if (event.type === 'session.closed') this.#open = false;
    } else if (event.type === 'response.event') {
      const response = event.event?.response;
      const usage = response?.usage;
      if (!usage || !['response.completed', 'response.incomplete', 'response.failed'].includes(event.event?.type ?? '')) return;
      if (response.id) {
        if (this.#counted.has(response.id)) return;
        this.#counted.add(response.id);
      }
      const model = response.model || this.#backend;
      const so = this.#models.get(model) ?? { model, responses: 0, inputTokens: 0, cachedInputTokens: 0, cacheWriteTokens: 0, outputTokens: 0, reasoningTokens: 0 };
      this.#models.set(model, {
        model,
        responses: so.responses + 1,
        inputTokens: so.inputTokens + (usage.input_tokens ?? 0),
        cachedInputTokens: so.cachedInputTokens + (usage.input_tokens_details?.cached_tokens ?? 0),
        cacheWriteTokens: so.cacheWriteTokens + (usage.input_tokens_details?.cache_write_tokens ?? 0),
        outputTokens: so.outputTokens + (usage.output_tokens ?? 0),
        reasoningTokens: so.reasoningTokens + (usage.output_tokens_details?.reasoning_tokens ?? 0),
      });
    }
  }

  read(): LiveUsage {
    const seconds = [...this.#seconds.values()].reduce((sum, each) => sum + each, 0);
    return { voice: { model: this.#voice, seconds, sessions: this.#seconds.size, final: !this.#open && this.#seconds.size > 0 && !this.#dropped }, backend: [...this.#models.values()] };
  }

  dropped(): void {
    if (this.#open) this.#dropped = true;
    this.#open = false;
  }
}

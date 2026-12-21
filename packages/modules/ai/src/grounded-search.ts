// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createVertex, type GoogleVertexProviderSettings } from '@ai-sdk/google-vertex';
import { generateText } from 'ai';
import * as z from 'zod';
import { ModelError } from './ports.ts';

const WebSource = z.object({ uri: z.url({ protocol: /^https?$/ }), title: z.string().nullish() });
export const GroundingMetadata = z.object({
  groundingChunks: z.array(z.object({ web: WebSource })).min(1),
  groundingSupports: z.array(z.object({
    segment: z.object({ startIndex: z.number().int().nonnegative().nullish(), endIndex: z.number().int().nonnegative().nullish(), text: z.string().nullish() }).nullish(),
    groundingChunkIndices: z.array(z.number().int().nonnegative()).nullish(),
  })).nullish(),
  webSearchQueries: z.array(z.string()).min(1),
  searchEntryPoint: z.object({ renderedContent: z.string().min(1) }),
});

export const GroundedAnswer = z.object({ text: z.string(), grounding: GroundingMetadata });
export type GroundedAnswer = z.infer<typeof GroundedAnswer>;

export interface GroundingUsage {
  model: string;
  region: string;
  inputTokens: number;
  outputTokens: number;
  cachedInputTokens?: number;
}

export interface GroundedSearchPort {
  readonly provider: string;
  answer(query: string, signal: AbortSignal, reportUsage?: (usage: GroundingUsage) => void): Promise<GroundedAnswer>;
}

export function vertexGroundedSearch(options: Pick<GoogleVertexProviderSettings, 'fetch' | 'googleAuthOptions'> & { project: string; region: string; model: string }): GroundedSearchPort {
  const { model, region, ...settings } = options;
  const vertex = createVertex({ ...settings, location: region });
  return {
    provider: 'vertex',
    async answer(query, signal, reportUsage): Promise<GroundedAnswer> {
      signal.throwIfAborted();
      const result = await generateText({
        model: vertex(model),
        prompt: query,
        tools: { google_search: vertex.tools.googleSearch({}) },
        maxRetries: 0,
        abortSignal: signal,
      });
      signal.throwIfAborted();
      const grounding = GroundingMetadata.safeParse(result.providerMetadata?.['vertex']?.['groundingMetadata']);
      if (!result.text.trim() || !grounding.success) {
        throw new ModelError('unavailable', 'The search returned no attributed answer.');
      }
      reportUsage?.({
        model: result.response.modelId || model,
        region,
        inputTokens: result.usage.inputTokens ?? 0,
        outputTokens: result.usage.outputTokens ?? 0,
        ...(result.usage.inputTokenDetails.cacheReadTokens === undefined ? {} : { cachedInputTokens: result.usage.inputTokenDetails.cacheReadTokens }),
      });
      return { text: result.text, grounding: grounding.data };
    },
  };
}

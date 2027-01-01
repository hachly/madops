// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { llm } from '@livekit/agents';
import * as phonicPlugin from '@livekit/agents-plugin-phonic';
import type { CallSetup } from '../setup.ts';

export const PHONIC_SAMPLE_RATE = 8_000;

const languageOf = (language: string): string => {
  const code = language.split('-')[0]?.toLowerCase() ?? 'en';
  return code === 'cmn' ? 'zh' : code;
};

export const phonicAsks = (setup: CallSetup): boolean => (setup.silence?.seconds ?? 0) <= 120;

export function phonic(setup: CallSetup, env: NodeJS.ProcessEnv): { model: llm.RealtimeModel; sampleRate: number } {
  const apiKey = env['PHONIC_API_KEY'];
  if (apiKey === undefined || apiKey === '') throw new Error('the voice worker needs PHONIC_API_KEY for the phonic engine');
  const language = languageOf(setup.language);
  const others = [...new Set((setup.languages ?? []).map(languageOf))].filter((l) => l !== language);
  const asks = phonicAsks(setup) ? setup.silence : undefined;
  const model = new phonicPlugin.realtime.RealtimeModel({
    apiKey,
    voice: setup.talkerVoice ?? 'sabrina',
    defaultLanguage: language,
    ...(others.length > 0 ? { additionalLanguages: others, multilingualMode: 'request' } : {}),
    generateWelcomeMessage: false,
    noInputEndConversationSec: 3_600,
    ...(asks ? { noInputPokeSec: asks.seconds, noInputPokeText: asks.prompt } : {}),
    ...(asks && setup.ownLines?.lines.includes(asks.prompt) ? { generateNoInputPokeText: true } : {}),
    extraConfig: { model: 'phonic-latest' },
  });
  return { model, sampleRate: PHONIC_SAMPLE_RATE };
}

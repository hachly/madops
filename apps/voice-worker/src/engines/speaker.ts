// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { inference, type voice } from '@livekit/agents';
import * as google from '@livekit/agents-plugin-google';
import type { CallSetup, Thinking, Worker } from '../setup.ts';
import { elevenVoiceState } from './elevenlabs-voices.ts';
import { chirpVoice } from './google-tts.ts';
import { museLive } from './muse-live.ts';
import { linesOf, openAiLive, sayExactly } from './openai-live.ts';
import { phonic, phonicAsks } from './phonic.ts';
import { brainOf, isPipeline, partsLine, pipeline, thinkingOf, type Noted } from './pipeline.ts';
import { chirpVoicesKept, ON_VERTEX } from './status.ts';

export const PLANNER = 'gemini-planner';
export const LIVE_ON_VERTEX = 'gemini-3.8-live';
const TALKER = 'gemini-live-1';
const EXTENDED = 'gemini-3.8-live-extended-thinking';
const API_NAMES: Record<string, string> = { 'gemini-3.1-flash-live': 'gemini-3.1-flash-live-preview' };

export interface Speaker {
  session: voice.AgentSessionOptions;
  sampleRate: number | null;
  heardAt?: number;
  runs: Record<string, string>;
  live: {
    exactly: (text: string, why: string) => string;
    parts?: (text: string) => string[];
    takesHistory: boolean;
    pokes: boolean;
    interject?: (instructions: string) => void;
    atEnd?: string | null;
    said?: (text: string) => string;
  } | null;
  notes: string[];
  warnings: string[];
  spent?: () => unknown;
}

export interface SpeakerOptions {
  noted: Noted;
  delegate?: ((said: string) => Promise<string>) | undefined;
}

export const talkerOf = (setup: CallSetup): string => (setup.engine === PLANNER ? (setup.talker ?? setup.liveModel?.id ?? (process.env['GEMINI_API_KEY'] ? TALKER : LIVE_ON_VERTEX)) : (setup.engine ?? 'pipeline'));

export const isOpenAi = (talker: string): boolean => talker.startsWith('gpt-live');
export const isMuse = (talker: string): boolean => talker.startsWith('muse-');

const untagged = (text: string): string => text.replace(/<[^<>]*>|\{[^{}]*\}|\[[^[\]]*\]/g, ' ').replace(/(\p{Ll}[.!?…]+)(?=\p{Lu})/gu, '$1 ');
export const plainly = (text: string, why: string): string => `${why}Say only this, word for word, then stop and wait for their answer: "${text}"`;
const level = (thinking: string | null | undefined): Record<string, string> => (thinking ? { thinking: thinking === 'none' ? 'minimal' : thinking.toLowerCase() } : {});

const listening = (): voice.AgentSessionOptions => ({ vad: new inference.VAD(), turnHandling: { turnDetection: 'realtime_llm', interruption: { resumeFalseInterruption: false } } });

export async function speakerOf(setup: CallSetup, worker: Worker, env: NodeJS.ProcessEnv, o: SpeakerOptions): Promise<Speaker> {
  const engine = setup.engine ?? 'pipeline';
  const planned = engine === PLANNER;
  const talker = talkerOf(setup);
  const behind = planned ? { thinks: brainOf(setup), ...level(thinkingOf(brainOf(setup), setup.thinking)) } : {};

  if (isPipeline(engine)) {
    const [voices, state] = await Promise.all([chirpVoicesKept(env), setup.elevenVoice !== undefined && engine.startsWith('pipeline-elevenlabs') ? elevenVoiceState(setup.elevenVoice, env) : undefined]);
    const { session, parts } = pipeline(setup, env, worker, engine, chirpVoice(setup.voice, setup.language, voices), state, o.noted);
    const m = parts.mouth;
    const speaks = { google: 'chirp-3-hd', fish: 'fish', gemini: engine.replace('pipeline-', ''), elevenlabs: engine.replace('pipeline-', '') }[m.by];
    return { session, sampleRate: null, runs: { hears: parts.hearing, thinks: parts.brain, speaks, ...level(parts.thinking) }, live: null, notes: [partsLine(parts, setup)], warnings: parts.fellBack };
  }

  if (isOpenAi(talker)) {
    const { model, sampleRate, talks, duplex, thinks, thinking, interject, usage } = openAiLive(setup, env, { model: talker === 'gpt-live' ? undefined : talker, voice: setup.talkerVoice, backend: planned || !setup.brain?.startsWith('gpt-') ? undefined : setup.brain, delegate: o.delegate, noted: o.noted });
    return {
      session: { llm: model, vad: new inference.VAD(), ...duplex },
      sampleRate,
      runs: { talks, ...(thinks ? { thinks } : {}), ...level(thinking), ...behind },
      live: { exactly: sayExactly, parts: linesOf, takesHistory: true, pokes: false, interject },
      notes: [],
      warnings: [],
      spent: usage,
    };
  }

  if (isMuse(talker)) {
    const { model, sampleRate, talks, thinks, thinking } = museLive({ ...setup, voice: setup.talkerVoice ?? '' }, env, { talks: talker, planner: planned, noted: o.noted });
    return {
      session: { llm: model, ...listening() },
      sampleRate,
      runs: { talks, ...(thinks ? { thinks } : {}), ...level(thinking), ...behind },
      live: { exactly: plainly, takesHistory: true, pokes: false },
      notes: [],
      warnings: [],
      spent: () => model.usage(),
    };
  }

  if (talker === 'phonic') {
    const { model, sampleRate } = phonic(setup, env);
    return { session: { llm: model, ...listening() }, sampleRate, runs: { talks: talker }, live: { exactly: plainly, takesHistory: false, pokes: phonicAsks(setup) }, notes: [], warnings: [] };
  }

  const { model, thinking } = gemini(planned ? { ...setup, thinking: 'low' } : setup, worker, env, talker);
  return { session: { llm: model, ...listening() }, sampleRate: null, heardAt: 16_000, runs: { talks: talker, ...level(thinking), ...behind }, live: { exactly: plainly, takesHistory: false, pokes: false, atEnd: talker === TALKER ? 'say goodbye to the user' : null, said: untagged }, notes: [], warnings: [] };
}

function gemini(setup: CallSetup, worker: Worker, env: NodeJS.ProcessEnv, id: string): { model: google.realtime.RealtimeModel; thinking: Thinking | undefined } {
  const onVertex = setup.liveModel?.id === id ? setup.liveModel.vertex : id in ON_VERTEX;
  const apiKey = env['GEMINI_API_KEY'];
  if (!onVertex && !apiKey) throw new Error(`${id} is served on the Gemini API only, and the voice worker has no GEMINI_API_KEY.`);
  const asked = id === EXTENDED && (setup.thinking ?? 'minimal') === 'minimal' ? 'low' : setup.thinking;
  const thinking = id === LIVE_ON_VERTEX ? undefined : asked;
  const only = (setup.languages?.length ?? 1) > 1 ? null : setup.language;
  const model = new google.realtime.RealtimeModel({
    model: id === LIVE_ON_VERTEX ? worker.model : ((onVertex ? ON_VERTEX : API_NAMES)[id] ?? id),
    ...(onVertex ? { vertexai: true, project: worker.project, location: worker.location } : { vertexai: false, apiKey: apiKey ?? '' }),
    ...(thinking && thinking !== 'minimal' ? { toolBehavior: 'NON_BLOCKING' as never } : {}),
    ...(thinking ? { thinkingConfig: { thinkingLevel: thinking.toUpperCase() as never } } : {}),
    voice: setup.voice,
    ...(only ? { language: only } : {}),
    instructions: setup.instructions,
    inputAudioTranscription: { languageCodes: setup.languages ?? [setup.language] },
    outputAudioTranscription: {},
    realtimeInputConfig: {
      automaticActivityDetection: { endOfSpeechSensitivity: 'END_SENSITIVITY_LOW' as never, silenceDurationMs: worker.silenceMs, prefixPaddingMs: 100 },
      ...(setup.interruptions === 'finish-sentence' ? { activityHandling: 'NO_INTERRUPTION' as never } : {}),
    },
    contextWindowCompression: { slidingWindow: {} },
  });
  return { model, thinking };
}

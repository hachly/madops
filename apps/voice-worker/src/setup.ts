// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { EventsConfig } from './events.ts';
import type { Hearing } from './engines/pipeline.ts';

export type Thinking = 'minimal' | 'low' | 'medium' | 'high' | 'xhigh';

export interface ToolSpec {
  name: string;
  description: string;
  parameters: Record<string, unknown>;
}

export interface Line {
  role: 'user' | 'assistant';
  text: string;
}

export interface CallSetup {
  direction: 'inbound' | 'outbound';
  instructions: string;
  voiceInstructions?: string;
  opening: string;
  greets?: { notice: string };
  voice: string;
  language: string;
  languages?: string[];
  tools: ToolSpec[];
  voicemail: string | null;
  toolSeconds: number;
  history?: Line[];
  engine?: string;
  hearing?: Hearing;
  brain?: string;
  liveModel?: { id: string; vertex: boolean };
  thinking?: Thinking;
  talker?: string;
  talkerVoice?: string;
  elevenVoice?: string;
  silence?: { seconds: number; prompt: string };
  ownLines?: { language: string; lines: string[] };
  interruptions?: 'allow' | 'finish-sentence';
  maxSeconds?: number;
  roomFirst?: boolean;
  ringSeconds?: number;
  test?: boolean;
}

export interface Worker {
  events: EventsConfig;
  project: string;
  location: string;
  model: string;
  silenceMs: number;
}

export function workerOf(env: NodeJS.ProcessEnv): Worker {
  const need = (name: string): string => {
    const value = env[name];
    if (value === undefined || value === '') throw new Error(`the voice worker needs ${name}`);
    return value;
  };
  return {
    events: { url: need('VOICE_EVENTS_URL'), project: need('LIVEKIT_PROJECT'), secret: need('VOICE_EVENT_SECRET') },
    project: need('GOOGLE_CLOUD_PROJECT'),
    location: env['VOICE_MODEL_LOCATION'] ?? 'us-central1',
    model: env['VOICE_MODEL'] ?? 'gemini-3.8-live',
    silenceMs: Number(env['VOICE_END_SILENCE_MS'] ?? 600),
  };
}

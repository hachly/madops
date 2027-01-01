// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { setTimeout as sleep } from 'node:timers/promises';
import { chirpVoices, readChirpVoices, type ChirpVoices } from './google-tts.ts';
import { askFor, listed } from './listed.ts';
import { partners, type Off, type Partner } from './partners.ts';

const fishCredit = listed("Fish Audio's credit", async (env, fetcher): Promise<{ off: string | null }> => {
  const answer = await fetcher('https://api.fish.audio/wallet/self/api-credit', { headers: { authorization: `Bearer ${env['FISH_API_KEY']}` }, signal: AbortSignal.timeout(5_000) });
  if (answer.status >= 500) throw new Error(`Fish Audio answered ${answer.status}`);
  if (!answer.ok) return { off: `Fish Audio refused this server's key (${answer.status}).` };
  const { has_credit } = (await answer.json()) as { has_credit?: unknown };
  return { off: has_credit === false ? 'The Fish Audio account has no credit left.' : null };
});

function enginesOff(env: NodeJS.ProcessEnv, fetcher: typeof fetch): Off[] {
  const off: Off[] = [];
  if (!env['GEMINI_API_KEY']) for (const engine of ['gemini-live-1', 'gemini-3.8-live-extended-thinking', 'gemini-3.1-flash-live']) off.push({ engine, reason: 'Served only on the Gemini API, and this server has no Gemini API key.' });
  if (!env['DEEPGRAM_API_KEY']) off.push({ engine: 'deepgram-flux', reason: 'This server has no Deepgram key.' });
  if (!env['ELEVEN_API_KEY']) for (const engine of ['pipeline-elevenlabs-v4-turbo', 'pipeline-elevenlabs-v4', 'elevenlabs-scribe']) off.push({ engine, reason: 'This server has no ElevenLabs key.' });
  const fish = env['FISH_API_KEY'] ? fishCredit(env, fetcher)?.off : 'This server has no Fish Audio key.';
  if (fish) for (const engine of ['pipeline-fish', 'fish-transcribe', 'fish-live', 'fish-realtime']) off.push({ engine, reason: fish });
  return off;
}

const NOT_A_CALLER = /translate|transcribe|robotics|duplex|native-audio|preview/;

const THINKS: Record<string, string[]> = {
  'gemini-live-1': ['minimal', 'low', 'medium', 'high'],
  'gemini-4-live': ['minimal', 'low', 'medium', 'high'],
  'gemini-3.8-live-extended-thinking': ['low', 'medium', 'high'],
};

export const ON_VERTEX: Record<string, string> = { 'gemini-3.8-live': 'gemini-3.8-live', 'gemini-2.5-flash-native-audio': 'gemini-live-2.5-flash-native-audio' };

export interface LiveModel {
  id: string;
  name: string;
  levels: string[];
  vertex: boolean;
}

const modelOf = (id: string, name: string): LiveModel => ({ id, name, levels: THINKS[id] ?? [], vertex: id in ON_VERTEX });
const versionOf = (id: string): number => Number(/(?:^|-)(\d+(?:\.\d+)?)(?:-|$)/.exec(id)?.[1] ?? 0);

const googleLive = listed("Google's live models", async (env, fetcher) => {
  const { models } = (await askFor('https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000', { 'x-goog-api-key': env['GEMINI_API_KEY'] ?? '' }, fetcher)) as { models?: { name?: unknown; displayName?: unknown }[] };
  const live = (models ?? []).flatMap(({ name, displayName }) => {
    const id = typeof name === 'string' ? name.replace(/^models\//, '') : '';
    return /^gemini-(?:.+-)?live(?:-|$)/.test(id) && !NOT_A_CALLER.test(id) ? [modelOf(id, typeof displayName === 'string' ? displayName : id)] : [];
  });
  if (live.length === 0) throw new Error('it names no live model');
  const forCalls = ({ id }: LiveModel): number => (id.startsWith('gemini-live-') ? 1 : 0);
  return live.sort((a, b) => forCalls(b) - forCalls(a) || versionOf(b.id) - versionOf(a.id) || a.id.length - b.id.length);
});

export function engines(env: NodeJS.ProcessEnv, fetcher: typeof fetch = fetch): { off: Off[]; live: (LiveModel | Partner)[]; chirp: ChirpVoices | null } {
  const google = env['GEMINI_API_KEY'] ? (googleLive(env, fetcher) ?? []) : [modelOf('gemini-3.8-live', 'Gemini 3.8 Live')];
  const others = partners(env, fetcher);
  return { off: [...enginesOff(env, fetcher), ...others.off], live: [...google, ...others.live], chirp: chirpVoices(env, fetcher) };
}

export async function chirpVoicesKept(env: NodeJS.ProcessEnv, fetcher: typeof fetch = fetch): Promise<ChirpVoices | null> {
  try {
    const kept = await fetcher(`http://127.0.0.1:${env['PORT'] ?? 8080}/engines`, { signal: AbortSignal.timeout(800) });
    const { chirp } = (await kept.json()) as { chirp?: ChirpVoices | null };
    if (chirp) return chirp;
  } catch {
  }
  return Promise.race([readChirpVoices(1_500), sleep(1_500)]).then((voices) => voices ?? null, () => null);
}

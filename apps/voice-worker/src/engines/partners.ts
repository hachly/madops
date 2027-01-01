// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { askFor, listed } from './listed.ts';
import { MUSE_BRAIN, MUSE_TALKER, museLevels, museModels } from './muse-live.ts';
import { MUSE_DEFAULT_VOICE, MUSE_VOICES } from './muse-live-voices.ts';
import { DEFAULT_BACKEND, DEFAULT_LIVE, OPENAI_VOICES, effortsOf, openAiModels } from './openai-live-models.ts';

export interface Off {
  engine: string;
  reason: string;
}

export interface PartnerVoice {
  id: string;
  name: string;
  languages: string[];
  sound: string | null;
}

export interface Partner {
  id: string;
  name: string;
  maker: string;
  brains: { id: string; name: string; levels: string[] }[];
  voices: PartnerVoice[];
}

const capital = (word: string): string => word.charAt(0).toUpperCase() + word.slice(1);
const nameOf = (id: string): string => id.split('-').map(capital).join(' ').replace(/^Gpt (?=Live)/, 'GPT-').replace(/^Gpt /, 'GPT-');
const soundOf = (...words: unknown[]): string | null => words.filter((word): word is string => typeof word === 'string' && word !== '').join(', ') || null;
const firstOf = <T extends { id: string }>(list: readonly T[], id: string): T[] => [...list].sort((a, b) => Number(b.id === id) - Number(a.id === id));
const shown = (levels: readonly string[]): string[] => levels.map((level) => (level === 'none' ? 'minimal' : level));

const OPENAI: PartnerVoice[] = OPENAI_VOICES.map((v) => ({ id: v.id, name: v.name, languages: [v.language], sound: soundOf(v.accent, v.gender) }));
const MUSE: PartnerVoice[] = firstOf(MUSE_VOICES, MUSE_DEFAULT_VOICE).map((v) => ({ id: v.id, name: v.name, languages: [v.locale], sound: soundOf(v.gender, v.tone) }));

const FISH: PartnerVoice[] = ['clara', 'nora', 'harper', 'patricia', 'owen', 'marco', 'milo', 'jonah'].map((id) => ({ id, name: capital(id), languages: ['en'], sound: null }));

const strings = (value: unknown): string[] => (Array.isArray(value) ? value.filter((x): x is string => typeof x === 'string') : []);

const phonicVoices = listed("Phonic's voices", async (env, fetcher): Promise<PartnerVoice[]> => {
  const { voices } = (await askFor('https://api.phonic.ai/v1/voices', { authorization: `Bearer ${env['PHONIC_API_KEY']}` }, fetcher)) as { voices?: Record<string, unknown>[] };
  return (voices ?? []).flatMap(({ id, name, gender, accent, style_tags, language_proficiency: speaks }) =>
    typeof id === 'string' ? [{ id, name: typeof name === 'string' ? name : id, languages: speaks !== null && typeof speaks === 'object' ? Object.keys(speaks) : [], sound: soundOf(gender, accent, ...strings(style_tags)) }] : [],
  );
});

const KEYS: Record<string, { key: string; name: string }> = {
  openai: { key: 'OPENAI_API_KEY', name: 'OpenAI' },
  meta: { key: 'META_MODEL_API_KEY', name: 'Meta' },
  phonic: { key: 'PHONIC_API_KEY', name: 'Phonic' },
};

export function partners(env: NodeJS.ProcessEnv, fetcher: typeof fetch): { live: Partner[]; off: Off[] } {
  const openAi = env['OPENAI_API_KEY'] ? openAiModels(env, fetcher) : { voices: [DEFAULT_LIVE], backends: [{ id: DEFAULT_BACKEND, levels: effortsOf(DEFAULT_BACKEND) }] };
  const muse = env['META_MODEL_API_KEY'] ? museModels(env, fetcher) : { talks: [MUSE_TALKER], thinks: [{ id: MUSE_BRAIN, levels: museLevels(MUSE_BRAIN) }] };
  const brains = (models: readonly { id: string; levels: string[] }[], first: string) => firstOf(models, first).map(({ id, levels }) => ({ id, name: nameOf(id), levels: shown(levels) }));
  const live: Partner[] = [
    ...(openAi?.voices ?? []).map((id) => ({ id, name: nameOf(id), maker: 'openai', brains: brains(openAi?.backends ?? [], DEFAULT_BACKEND), voices: OPENAI })),
    ...(muse?.talks ?? []).map((id) => ({ id, name: nameOf(id), maker: 'meta', brains: brains(muse?.thinks ?? [], MUSE_BRAIN), voices: MUSE })),
    { id: 'phonic', name: 'Phonic', maker: 'phonic', brains: [], voices: (env['PHONIC_API_KEY'] && phonicVoices(env, fetcher)) || [] },
    { id: 'fish-live', name: 'Fish Live 3', maker: 'fish', brains: [], voices: FISH },
    { id: 'fish-realtime', name: 'Fish Realtime1-Mini', maker: 'fish', brains: [], voices: FISH },
  ];
  const off = live.flatMap(({ id, maker }) => {
    const need = KEYS[maker];
    return need && !env[need.key] ? [{ engine: id, reason: `This server has no ${need.name} key.` }] : [];
  });
  if (openAi?.voices.length === 0) off.push({ engine: 'gpt-live', reason: "OpenAI lists no realtime voice for this server's key." });
  if (muse?.talks.length === 0) off.push({ engine: 'muse-realtime-voice', reason: "Meta lists no realtime voice for this server's key." });
  return { live, off };
}

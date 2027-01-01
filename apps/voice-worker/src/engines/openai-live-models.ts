// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { askFor, listed } from './listed.ts';

export interface OpenAiVoice {
  id: string;
  name: string;
  language: string;
  accent: string | null;
  gender: 'female' | 'male' | null;
}

const voice = (id: string, name: string, language: string, accent: string | null, gender: OpenAiVoice['gender']): OpenAiVoice => ({ id, name, language, accent, gender });

export type Effort = 'none' | 'low' | 'medium' | 'high' | 'xhigh' | 'max';

export interface OpenAiModels {
  voices: string[];
  backends: { id: string; levels: Effort[] }[];
}

export const DEFAULT_LIVE = 'gpt-live-1.2';
export const DEFAULT_BACKEND = 'gpt-6-luna';

const EFFORTS: readonly Effort[] = ['none', 'low', 'medium', 'high', 'xhigh', 'max'];
const TAKES_NONE = /^gpt-6-(?:luna|sol)$|^gpt-6\.1-terra$/;

const versionOf = (id: string): number[] => (/^gpt-(?:live-)?(\d+(?:\.\d+)?)/.exec(id)?.[1] ?? '0').split('.').map(Number);
const newer = (a: string, b: string): number => {
  const [x, y] = [versionOf(a), versionOf(b)];
  return (y[0] ?? 0) - (x[0] ?? 0) || (y[1] ?? 0) - (x[1] ?? 0) || a.localeCompare(b);
};

export const effortsOf = (backend: string): Effort[] => EFFORTS.filter((effort) => effort !== 'none' || TAKES_NONE.test(backend));

export const effortFor = (backend: string, asked: string | undefined): Effort | undefined => effortsOf(backend).find((effort) => effort === asked || (asked === 'minimal' && effort === 'none')) ?? (asked === 'minimal' ? 'low' : undefined);

export function modelsIn(ids: readonly string[]): OpenAiModels {
  return {
    voices: ids.filter((id) => /^gpt-live-\d+(?:\.\d+)?(?:-(?!transcribe|translate)[a-z]+)?$/.test(id)).sort(newer),
    backends: ids
      .filter((id) => /^gpt-\d+(?:\.\d+)?-(?:luna|terra|sol|astra)$/.test(id) && (versionOf(id)[0] ?? 0) >= 6)
      .sort(newer)
      .map((id) => ({ id, levels: effortsOf(id) })),
  };
}

export const openAiModels = listed("OpenAI's models", async (env, fetcher): Promise<OpenAiModels> => {
  const { data } = (await askFor(`${(env['OPENAI_BASE_URL'] || 'https://api.openai.com/v1').replace(/\/$/, '')}/models`, { authorization: `Bearer ${env['OPENAI_API_KEY']}` }, fetcher)) as { data?: { id?: unknown }[] };
  return modelsIn((data ?? []).flatMap((model) => (typeof model.id === 'string' ? [model.id] : [])));
});

export const OPENAI_VOICES: readonly OpenAiVoice[] = [
  voice('marin', 'Marin', 'en', null, null),
  voice('pearl', 'Pearl', 'en', 'Australian', 'female'),
  voice('quartz', 'Quartz', 'en', 'Australian', 'female'),
  voice('ripple', 'Ripple', 'en', 'Australian', 'male'),
  voice('halo', 'Halo', 'en', 'British', 'female'),
  voice('vesper', 'Vesper', 'en', 'British', 'male'),
  voice('aabha', 'Aabha', 'en', 'Indian', 'female'),
  voice('willow', 'Willow', 'en', 'Irish', 'female'),
  voice('stone', 'Stone', 'en', 'Irish', 'male'),
  voice('gleam', 'Gleam', 'en', 'North American', 'female'),
  voice('meridian', 'Meridian', 'en', 'North American', 'male'),
  voice('beacon', 'Beacon', 'en', 'Filipino', 'male'),
  voice('delta', 'Delta', 'en', 'Southern US', 'female'),
  voice('cinder', 'Cinder', 'en', 'Southern US', 'male'),
  voice('calandria', 'Calandria', 'es', 'Argentine', 'female'),
  voice('compas', 'Compás', 'es', 'Argentine', 'male'),
  voice('hornero', 'Hornero', 'es', 'Argentine', 'male'),
  voice('luciernaga', 'Luciérnaga', 'es', 'Mexican', 'female'),
  voice('destello', 'Destello', 'es', 'Mexican', 'male'),
  voice('senda', 'Senda', 'es', 'Spain', 'female'),
  voice('lino', 'Lino', 'es', 'Spain', 'male'),
  voice('bossa', 'Bossa', 'pt', 'Brazilian', 'female'),
  voice('tempo', 'Tempo', 'pt', 'Brazilian', 'male'),
  voice('brise', 'Brise', 'fr', null, 'female'),
  voice('sillage', 'Sillage', 'fr', null, 'male'),
  voice('nuri', 'Nuri', 'de', null, 'female'),
  voice('juni', 'Juni', 'de', null, 'female'),
  voice('flitz', 'Flitz', 'de', null, 'male'),
  voice('yomna', 'Yomna', 'ar', 'Egyptian', 'female'),
  voice('nader', 'Nader', 'ar', 'Egyptian', 'male'),
  voice('nira', 'Nira', 'hi', null, 'female'),
  voice('harema', 'Harema', 'ja', null, 'female'),
  voice('shida', 'Shida', 'ja', null, 'male'),
  voice('noeul', 'Noeul', 'ko', null, 'female'),
  voice('sandeul', 'Sandeul', 'ko', null, 'male'),
  voice('bailin', 'Bailin', 'zh', null, 'female'),
  voice('tanyang', 'Tanyang', 'zh', null, 'male'),
  voice('yaz', 'Yaz', 'tr', null, 'female'),
  voice('orkun', 'Orkun', 'tr', null, 'male'),
];

export function voiceFor(language: string, asked: string | undefined): string {
  if (asked !== undefined && OPENAI_VOICES.some((known) => known.id === asked)) return asked;
  const spoken = language.toLowerCase().split('-')[0];
  return OPENAI_VOICES.find((known) => known.language === spoken)?.id ?? 'marin';
}

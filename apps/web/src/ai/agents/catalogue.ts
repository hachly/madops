// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolInput } from '../../api/tools.generated.ts';
import type { Money } from '../../money/common.tsx';
import type { Formatters } from '../../i18n/format.ts';
import { modelName, type Level } from '../models.ts';
import type { VoiceSettings } from '../types.ts';

export type Hearing = NonNullable<ToolInput<'live-ai-agents.voice.set'>['hearing']>;

export interface Parts {
  engine?: string;
  hearing?: Hearing;
  brain?: string;
  thinking?: Level;
  voiceId?: string;
  elevenVoiceId?: string;
  talker?: string;
  talkerVoiceId?: string;
}

export interface VoiceOption {
  id: string;
  name: string;
  description: string | null;
  available: boolean;
  reason: string | null;
  set: Parts;
  recommended?: boolean;
  fallsBack?: boolean;
  oneLanguage?: boolean;
  longestMinutes?: number;
  languages?: string[];
  sample?: boolean;
  price?: Money | null;
  pickers?: VoicePicker[];
}

export interface VoicePicker {
  id: string;
  name: string;
  note: string | null;
  options: VoiceOption[];
}

export interface VoiceMode extends VoiceOption {
  engines: string[];
  tag?: string | null;
  pickers: VoicePicker[];
}

export interface Catalogue {
  modes: VoiceMode[];
  defaults: { engine: string; hearing: Hearing; brain: string; elevenVoiceId: string | null };
}

export type Chosen = Record<keyof Parts, string>;

export interface Setup {
  mode: string;
  talks: string | null;
  thinks: string | null;
  thinking: string | null;
  sound: string;
  price: Money | null;
}

const keysOf = (parts: Parts) => Object.keys(parts) as (keyof Parts)[];

export const isPicked = (option: { set: Parts }, now: Chosen) => keysOf(option.set).every((key) => option.set[key] === now[key]);

const baseOf = (language: string) => language.split('-')[0]?.toLowerCase();

export function languageName(code: string, locale: string): string {
  try {
    return new Intl.DisplayNames([locale], { type: 'language' }).of(code) ?? code;
  } catch {
    return code;
  }
}

export const speaksAll = (option: VoiceOption, spoken: readonly string[]) => option.oneLanguage !== true || (spoken.length < 2 && !spoken.some((l) => baseOf(l) === 'ka'));

export const speaks = (option: VoiceOption, language: string) => option.languages === undefined || !language || option.languages.some((l) => baseOf(l) === baseOf(language));

export function chosenOf(voice: (Partial<Pick<VoiceSettings, keyof Parts>> & Pick<VoiceSettings, 'languages'>) | null, catalogue: Catalogue): Chosen {
  const d = catalogue.defaults;
  const standard = catalogue.modes.find((m) => m.id === 'standard');
  const language = voice?.languages[0] ?? '';
  const runs = (picker: string, key: 'engine' | 'hearing', value: string) => {
    const option = standard?.pickers.find((p) => p.id === picker)?.options.find((o) => o.set[key] === value);
    return option?.fallsBack !== true || (option.available && speaks(option, language));
  };
  const engine = voice?.engine ?? d.engine;
  const hearing = voice?.hearing ?? d.hearing;
  return settled(catalogue, language, {
    engine: runs('voice-model', 'engine', engine) ? engine : d.engine,
    hearing: runs('listening', 'hearing', hearing) ? hearing : d.hearing,
    brain: voice?.brain ?? d.brain,
    thinking: voice?.thinking ?? '',
    voiceId: voice?.voiceId ?? '',
    elevenVoiceId: voice?.elevenVoiceId ?? d.elevenVoiceId ?? '',
    talker: voice?.talker ?? '',
    talkerVoiceId: voice?.talkerVoiceId ?? '',
  });
}

export const modeOf = (catalogue: Catalogue, engine: string): VoiceMode | undefined => catalogue.modes.find((m) => m.engines.includes(engine)) ?? catalogue.modes.find((m) => m.id === 'realtime');

const NAMED = ['model', 'talks', 'brain'];

export const picksModel = (picker: VoicePicker) => NAMED.includes(picker.id);

export function pickedIn(picker: VoicePicker, now: Chosen): VoiceOption | undefined {
  return picker.options.find((o) => isPicked(o, now));
}

export function unlisted(picker: VoicePicker, now: Chosen): VoiceOption | undefined {
  if (picker.id !== 'model' || picker.options.length === 0 || pickedIn(picker, now)) return undefined;
  const like = picker.options.find((o) => o.recommended) ?? picker.options[0];
  return { id: `saved-${now.engine}`, name: modelName(now.engine), description: null, available: true, reason: null, set: {}, price: null, pickers: (like?.pickers ?? []).filter((p) => p.id !== 'thinking') };
}

const standIn = (picker: VoicePicker, language: string) => picker.options.find((o) => (picker.id === 'voice' ? o.languages !== undefined && speaks(o, language) : o.recommended));

function settled(catalogue: Catalogue, language: string, chosen: Chosen): Chosen {
  const settle = (now: Chosen, picker: VoicePicker): Chosen => {
    const picked = pickedIn(picker, now);
    const option = (picked?.set.voiceId !== undefined && !speaks(picked, language) ? standIn(picker, language) : picked) ?? unlisted(picker, now) ?? standIn(picker, language);
    return (option?.pickers ?? []).reduce(settle, { ...now, ...option?.set });
  };
  return (modeOf(catalogue, chosen.engine)?.pickers ?? []).reduce(settle, chosen);
}

export const withParts = (catalogue: Catalogue, language: string, now: Chosen, set: Parts): Chosen => settled(catalogue, language, { ...now, ...set });

export function pickersNow(catalogue: Catalogue, now: Chosen): VoicePicker[] {
  const walk = (picker: VoicePicker): VoicePicker[] => [picker, ...((pickedIn(picker, now) ?? unlisted(picker, now))?.pickers ?? []).flatMap(walk)];
  return (modeOf(catalogue, now.engine)?.pickers ?? []).flatMap(walk);
}

export const voiceEndsAfter = (catalogue: Catalogue, voice: VoiceSettings): number => {
  const now = chosenOf(voice, catalogue);
  return pickersNow(catalogue, now).map((p) => pickedIn(p, now)?.longestMinutes).find((minutes) => minutes !== undefined) ?? Infinity;
};

export const partsOf = (catalogue: Catalogue, now: Chosen): Parts => Object.assign({ engine: now.engine }, ...pickersNow(catalogue, now).map((p) => pickedIn(p, now)?.set)) as Parts;

export const changesOf = (from: Parts, to: Parts): Parts => Object.fromEntries(Object.entries(to).filter(([key, value]) => from[key as keyof Parts] !== value));

export const sameParts = (a: Parts, b: Parts) => Object.keys(changesOf(a, b)).length === 0;

export function setupOf(catalogue: Catalogue, now: Chosen): Setup {
  const mode = modeOf(catalogue, now.engine);
  const setup: Setup = { mode: mode?.name ?? '', talks: null, thinks: null, thinking: null, sound: '', price: mode?.price ?? null };
  const sound: string[] = [];
  for (const picker of pickersNow(catalogue, now)) {
    const option = pickedIn(picker, now) ?? unlisted(picker, now);
    if (!option) continue;
    if (option.price !== undefined) setup.price = option.price;
    if (picker.id === 'thinking') setup.thinking = option.set.thinking ?? null;
    else if (picker.id === 'brain') setup.thinks = option.name;
    else if (picksModel(picker)) setup.talks = option.name;
    else sound.push(option.name);
  }
  return { ...setup, sound: sound.join(' · ') };
}

export const modelOf = (setup: Setup) => [setup.talks, setup.thinks].filter(Boolean).join(' + ');

export function namesOf(catalogue: Catalogue): (id: string) => string {
  const names = new Map<string, string>();
  const add = (picker: VoicePicker) => {
    for (const option of picker.options) {
      if (picksModel(picker)) for (const key of keysOf(option.set)) names.set(option.set[key] ?? option.id, option.name);
      option.pickers?.forEach(add);
    }
  };
  for (const mode of catalogue.modes) mode.pickers.forEach(add);
  return (id) => names.get(id) ?? modelName(id);
}

export const minutePrice = (format: Formatters, price: Money) => format.unitPrice(Math.round(price.amountMicros / 100) * 100, price.currency);

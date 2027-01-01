// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const LEVELS = ['minimal', 'low', 'medium', 'high'] as const;
export type Level = (typeof LEVELS)[number];
export type TextLevel = Exclude<Level, 'minimal'>;

export interface ListedModel {
  id: string;
  name: string;
  levels: string[];
  recommended?: boolean;
}

export const isLevel = (value: unknown): value is Level => LEVELS.some((level) => level === value);
export const isTextLevel = (value: unknown): value is TextLevel => isLevel(value) && value !== 'minimal';

const SPELLED: Record<string, string> = { flash_lite: 'Flash-Lite', tts: 'TTS', elevenlabs: 'ElevenLabs' };

export function modelName(id: string): string {
  return id
    .replace(/-(\d{8}|\d{4}-\d\d-\d\d)$/, '')
    .replace(/(\d)-(?=\d)/g, '$1.')
    .replace('flash-lite', 'flash_lite')
    .replace(/^gpt-/, 'GPT~')
    .split('-')
    .map((word) => SPELLED[word] ?? (word ? word[0]?.toUpperCase() + word.slice(1) : word))
    .join(' ')
    .replace('~', '-');
}

// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { MessageKey } from '../../../i18n/translator.ts';
import { kindWords, type STEP_CHOICES } from '../steps.ts';
import type { Step } from '../types.ts';

export type ToolPreset = Exclude<Extract<(typeof STEP_CHOICES)[number], { kind: 'tool' }>['id'], 'tool'>;

export function panelKindName(step: Step): MessageKey {
  return kindWords(step);
}
